/**
 * `window.omp`'s transport for a paired web page: the JSON frames of shared/web-protocol.ts over one WebSocket
 * to the host (design §2.2, §8).
 *
 * - Connect: a one-time ticket (`fetchTicket`), the socket opened with `momo.v1` and `ticket.<token>` as its
 *   subprotocols, the host's `hello` first. A host whose `minClient` is newer than this page's protocol makes
 *   the page reload (a stale cached bundle); a 4401 close or a refused ticket means the device is unpaired.
 * - Reconnect: a dropped socket retries at once, then after 0.25, 0.5 and 1 s, then every second while the page is
 *   seen (doubling to 8 s while hidden), with a little jitter; a page coming back from sleep (`wake()`: visible,
 *   online, pageshow, resume, focus) retries at once, abandoning a stale or interrupted attempt: a request on a route
 *   that no longer exists (the phone changed networks) is never answered. An attempt gives up on its ticket after 4 s
 *   and on the host's `hello` after 5 s. The host keeps a disconnected device's window parked.
 *   A reconnect offers the last connection's id (`resume.<connId>`); the host's `hello` says `resumed` when that
 *   connection ended with every event acknowledged and no push reached the device since, and the page carries on.
 *   Otherwise events were missed (or a call the drop failed is unanswered) and the page catches up in place
 *   (`onResync`, with the cause). A host that dropped stream pushes while the page was hidden sends `hello` again on its return.
 * - Liveness: while the page is seen, 5 s without a frame from the host makes it ask (`ping`); a question left
 *   without a pong for 2.5 s means the link is dead, and the page drops it and reconnects. A socket that went silent (a
 *   network change, a route that died) used to hold the page stale for up to a minute. A late tick (the phone
 *   slept) gives the host one fresh chance to answer, not another on every tick. The host pings every 20 s.
 * - Acks: the last event `seq` applied goes back, coalesced; the host resumes only a connection fully acknowledged.
 * - Calls made while the link is down wait for it (up to `connectWaitMs`); calls in flight when it drops fail.
 */
import { codedError, isIpcErrorCode } from "../../shared/ipc-error-codes";
import { IPC_COMMANDS as C, type IpcRpcCommandForTabPayload } from "../../shared/ipc-types";
import type { OmpTransport } from "../../shared/omp-api";
import type { WebClientFrame, WebFeatures, WebPermission, WebServerFrame } from "../../shared/web-protocol";
import { WEB_PROTOCOL_VERSION } from "../../shared/web-protocol";
import { translate } from "../lib/i18n";
import { UnpairedError } from "./session";

export type WsConnectionState =
	/** The first connection is being made. */
	| "connecting"
	| "open"
	/** The link dropped; retrying. */
	| "reconnecting"
	/** The host no longer knows this device; pairing is needed. */
	| "unpaired"
	/** The host needs a newer page than this one. */
	| "outdated"
	| "closed";

/** Why the page needs to load its state again (`onResync`). */
export type ResyncCause = "missed-events" | "lost-calls" | "stale-link" | "read-timeout";

/** The part of the browser `WebSocket` the transport uses. */
export interface WsLike {
	readonly readyState: number;
	send(data: string): void;
	close(code?: number, reason?: string): void;
	onopen: ((event: unknown) => void) | null;
	onmessage: ((event: { data: unknown }) => void) | null;
	onclose: ((event: { code: number }) => void) | null;
	onerror: ((event: unknown) => void) | null;
}

export interface WsTransportOptions {
	url: string;
	/** `signal` aborts when the attempt gives up on it (`ticketMs`) or a wake abandons it. */
	fetchTicket: (signal: AbortSignal) => Promise<string>;
	createSocket: (url: string, protocols: string[]) => WsLike;
	/** The page's protocol version; defaults to this build's. */
	protocol?: number;
	setTimer?: (callback: () => void, ms: number) => unknown;
	clearTimer?: (handle: unknown) => void;
	now?: () => number;
	random?: () => number;
	/** The page is visible (presence frames and the first one after connecting). */
	isVisible?: () => boolean;
	/** The host named a newer minimum client: the page is stale. */
	onOutdated?: () => void;
	/**
	 * The link came back after a drop and the page must load its state again: `missed-events` when the host could not
	 * resume the last connection (events were dropped, or it restarted), `lost-calls` when it did but a call the drop
	 * failed is unanswered, or `stale-link` after waking a disconnected page or replacing a dead socket. A
	 * `read-timeout` can also happen without a reconnect: the link answers but a session read did not.
	 */
	onResync?: (cause: ResyncCause) => void;
	/** No pairing for this browser. */
	onUnpaired?: () => void;
	/** While the page is seen: how long without a frame from the host before it asks whether the link still works. */
	quietMs?: number;
	/** How long a question (`ping`) may go unanswered before the link counts as dead. */
	answerMs?: number;
	/** How long an attempt waits for its ticket before it gives up and tries again. */
	ticketMs?: number;
	/** How long a call waits for a link that is down before it fails. */
	connectWaitMs?: number;
	/** How long a socket may take to deliver `hello`. */
	helloMs?: number;
}

const OPEN = 1;
/** The close code the host sends a revoked device. */
const CLOSE_REVOKED = 4401;
/** Waits before the retries after a drop; past the list each wait is its last one while the page is seen. */
const RETRY_MS = [0, 250, 500, 1000] as const;
/** A hidden page has nobody waiting: its waits keep doubling up to this. */
const HIDDEN_RETRY_MAX_MS = 8000;
/** Check idle time every second. A timer over two ticks late can mean the phone slept. */
const LIVENESS_TICK_MS = 1000;
/** A wake abandons an attempt older than this for a fresh one. */
const STALE_ATTEMPT_MS = 1000;
const ACK_DELAY_MS = 150;
/** The host's frame limit; a bigger request fails here with a reason instead of closing the socket. */
const MAX_FRAME_BYTES = 1_000_000;

interface Pending {
	resolve: (value: unknown) => void;
	reject: (error: Error) => void;
	due: number;
}

// Reads and view acknowledgements awaited by resyncPage. Never time out (or replay) a prompt, a
// tool call or other work just because it shares the socket. Allow the host its command budget plus
// a round trip, with the page's normal connection wait as the floor.
const VIEW_CALLS = new Set<string>([
	C.GET_TABS,
	C.SET_ACTIVE_TAB,
	C.SET_TAB_VIEW,
	C.EXTENSION_UI_OPEN,
	C.EXTENSION_UI_STATE,
	C.REMOTE_GET_STATE,
	C.SESSIONS_HELD,
	C.REMOTE_OPENED_TABS,
]);
const SESSION_READS = new Set([
	"get_state",
	"get_transcript_page",
	"get_goal",
	"get_checkout_peers",
	"get_next_prompt",
	"get_queue",
	"get_subagents",
	"get_settings",
	"agent_control_review",
]);

function readWait(channel: string, payload: unknown, wait: number): number {
	// A catalog read may wait for a stock scan or a peer page (listing.rs, DEFAULT_REQUEST_TIMEOUT_MS).
	// Keep the same margin for its companion summaries, which can arrive on the same busy socket.
	if (channel === C.SESSIONS_LIST || channel === C.SESSION_SUMMARIES) return Math.max(wait, 30_000 + 5000);
	if (VIEW_CALLS.has(channel)) return wait;
	if (channel !== C.RPC_COMMAND_FOR_TAB && channel !== C.RPC_COMMAND) return Infinity;
	const request = payload as IpcRpcCommandForTabPayload | undefined;
	if (!request?.command || !SESSION_READS.has(request.command.type)) return Infinity;
	return Math.max(wait, (request.timeoutMs ?? 0) + 5000);
}

interface Waiting {
	run: () => void;
	fail: (error: Error) => void;
	timer: unknown;
}

/** One connection attempt: the ticket request and the socket that follows it. */
interface Attempt {
	readonly abort: AbortController;
	readonly startedAt: number;
	interrupted: boolean;
}

/** `promise`, or a rejection as soon as `signal` aborts (a fake or a browser that ignores the signal still lets go). */
function untilAborted<T>(promise: Promise<T>, signal: AbortSignal): Promise<T> {
	const { promise: aborted, reject } = Promise.withResolvers<never>();
	if (signal.aborted) reject(new Error("aborted"));
	else signal.addEventListener("abort", () => reject(new Error("aborted")), { once: true });
	return Promise.race([promise, aborted]);
}

/**
 * An error the way Electron's `invoke` rejection carries a code: `[code] message`. The host sends a `codedError`'s
 * message as thrown, marker included (`webError`), so the marker is added only when the message lacks it, and only for
 * a code the page words (`ipcErrorCode`): any other (`tool_error`) says nothing a person could read, and the desktop
 * window's transport never shows it either.
 */
function hostError(error: { message: string; code?: string }): Error {
	if (!isIpcErrorCode(error.code) || error.message.startsWith(`[${error.code}]`)) return new Error(error.message);
	return new Error(`[${error.code}] ${error.message}`);
}

function byteLength(text: string): number {
	return text.length > MAX_FRAME_BYTES / 4 ? new TextEncoder().encode(text).byteLength : text.length;
}

function isServerFrame(value: unknown): value is WebServerFrame {
	return typeof value === "object" && value !== null && "t" in value && typeof value.t === "string";
}

export class WsTransport implements OmpTransport {
	readonly #options: WsTransportOptions;
	readonly #protocol: number;
	readonly #quietMs: number;
	readonly #answerMs: number;
	readonly #ticketMs: number;
	readonly #connectWaitMs: number;
	readonly #helloMs: number;
	readonly #listeners = new Map<string, Set<(data: unknown) => void>>();
	readonly #stateListeners = new Set<(state: WsConnectionState) => void>();
	readonly #pending = new Map<number, Pending>();
	readonly #waiting = new Set<Waiting>();

	#state: WsConnectionState = "closed";
	#socket: WsLike | null = null;
	/** The socket is open and the host's `hello` arrived. */
	#ready = false;
	#nextId = 1;
	/** Failed attempts since the last `hello`: picks the next wait. */
	#failures = 0;
	#everConnected = false;
	#started = false;
	/** The connection attempt under way, until its `hello` or its end. */
	#attempt: Attempt | null = null;
	#retryTimer: unknown = null;
	#helloTimer: unknown = null;
	#livenessTimer: unknown = null;
	#ackTimer: unknown = null;
	#lastSeq = 0;
	#ackedSeq = 0;
	#lastInbound = 0;
	#presenceVisible = true;
	/** An unanswered ping. A ping sent after sleep gets no further extension without a pong. */
	#probe: { due: number; afterSleep: boolean } | null = null;
	#features: WebFeatures | null = null;
	#grants: readonly WebPermission[] | null = null;
	#hostBuild: string | null = null;
	/** The last connection's id: a reconnect offers it (`resume.<connId>`) so the host can continue it. */
	#connId: string | null = null;
	/** A clean resume alone cannot repair an interrupted call or confirm a stale page's local state. */
	#catchUp: ResyncCause | null = null;
	/** Callers of `answered()` waiting for the host's next frame. */
	readonly #heard = new Set<() => void>();

	constructor(options: WsTransportOptions) {
		this.#options = options;
		this.#protocol = options.protocol ?? WEB_PROTOCOL_VERSION;
		this.#quietMs = options.quietMs ?? 5000;
		this.#answerMs = options.answerMs ?? 2500;
		this.#ticketMs = options.ticketMs ?? 4000;
		this.#connectWaitMs = options.connectWaitMs ?? 15_000;
		this.#helloMs = options.helloMs ?? 5000;
	}

	get state(): WsConnectionState {
		return this.#state;
	}

	/** What the host offered in its last `hello`. */
	get features(): WebFeatures | null {
		return this.#features;
	}

	/** What the host's last `hello` said this device may call. */
	get grants(): readonly WebPermission[] | null {
		return this.#grants;
	}

	/** The page build the host serves, as its last `hello` named it (`WEB_BUILD_META`); null from an older host. */
	get hostBuild(): string | null {
		return this.#hostBuild;
	}

	onState(listener: (state: WsConnectionState) => void): () => void {
		this.#stateListeners.add(listener);
		return () => this.#stateListeners.delete(listener);
	}

	/** Begin connecting; safe to call twice. */
	start(): void {
		if (this.#started) return;
		this.#started = true;
		this.#setState("connecting");
		void this.#connect();
	}

	/** A browser can leave a dead socket marked OPEN or delay its close event until well after a return. */
	wake(): void {
		if (!this.#started) return;
		this.#clearTimer(this.#retryTimer);
		this.#retryTimer = null;
		this.#failures = 0;
		const socket = this.#socket;
		if (this.#ready && socket?.readyState === OPEN) {
			if (!(this.#options.isVisible?.() ?? true)) return;
			if (!this.#presenceVisible) this.setPresence(true);
			// A focus-only return can precede the first thawed timer, with no intervening visibility event.
			if (this.#probe && this.#now() >= this.#probe.due) this.#probeExpired();
			else this.#ask();
			return;
		}
		if (this.#everConnected) this.#catchUp ??= "stale-link";
		if (this.#ready) {
			this.#drop(4000, "closed on wake");
			return;
		}
		const attempt = this.#attempt;
		if (attempt) {
			const closing = socket && socket.readyState > OPEN;
			if (!closing && !attempt.interrupted && this.#now() - attempt.startedAt < STALE_ATTEMPT_MS) return;
			this.#abandonAttempt();
		}
		void this.#connect();
	}

	/** Tell the host whether the page is visible (it stops full streams for a hidden one). */
	setPresence(visible: boolean): void {
		if (!visible && this.#attempt) this.#attempt.interrupted = true;
		if (visible !== this.#presenceVisible) this.#probe = null;
		this.#presenceVisible = visible;
		this.#send({ t: "presence", visible });
	}

	/**
	 * Resolves once the host is heard after this call: on an open link the page asks (`ping`) and any frame answers; a
	 * link that is down, or that never answers and is dropped for it (liveness), answers with the next connection's
	 * `hello`. A link that looks open can be a dead route the page has not noticed yet; only a frame heard says the
	 * route works.
	 */
	answered(): Promise<void> {
		const { promise, resolve } = Promise.withResolvers<void>();
		this.#heard.add(resolve);
		if (this.#ready) this.#ask();
		return promise;
	}

	/** Stop for good (tests, page teardown). */
	close(): void {
		this.#started = false;
		this.#clearTimer(this.#retryTimer);
		this.#retryTimer = null;
		this.#abandonAttempt();
		this.#setState("closed");
		this.#drop(1000, "closed");
	}

	invoke<T>(channel: string, ...args: unknown[]): Promise<T> {
		const requestId = crypto.randomUUID();
		return new Promise<T>((resolve, reject) => {
			const run = () => {
				const id = this.#nextId++;
				const frame: WebClientFrame = { t: "inv", id, requestId, ch: channel, a: args };
				let text: string;
				try {
					text = JSON.stringify(frame);
				} catch (error) {
					reject(codedError("invalid_content", error instanceof Error ? error.message : String(error)));
					return;
				}
				if (byteLength(text) > MAX_FRAME_BYTES) {
					reject(codedError("invalid_content", translate("web.call.tooLarge")));
					return;
				}
				if (!this.#write(text)) {
					reject(codedError("remote_offline", translate("web.call.closed")));
					return;
				}
				const due = this.#now() + readWait(channel, args[0], this.#connectWaitMs);
				this.#pending.set(id, { resolve: value => resolve(value as T), reject, due });
			};
			if (this.#ready) run();
			else this.#wait(run, error => reject(codedError("remote_offline", error.message)));
		});
	}

	send(channel: string, ...args: unknown[]): void {
		this.#send({ t: "snd", ch: channel, a: args });
	}

	on(channel: string, listener: (data: unknown) => void): () => void {
		let set = this.#listeners.get(channel);
		if (!set) {
			set = new Set();
			this.#listeners.set(channel, set);
		}
		set.add(listener);
		return () => {
			set.delete(listener);
		};
	}

	// --- connection ---------------------------------------------------------------------------------

	#now(): number {
		return (this.#options.now ?? Date.now)();
	}

	#after(ms: number, callback: () => void): unknown {
		return (this.#options.setTimer ?? ((cb, delay) => setTimeout(cb, delay)))(callback, ms);
	}

	#clearTimer(handle: unknown): void {
		if (handle === null || handle === undefined) return;
		(this.#options.clearTimer ?? ((h: unknown) => clearTimeout(h as ReturnType<typeof setTimeout>)))(handle);
	}

	#setState(state: WsConnectionState): void {
		if (this.#state === state) return;
		this.#state = state;
		// A failing subscriber must not strand the badge, prevent a retry or leave held calls waiting.
		for (const listener of this.#stateListeners) {
			if (this.#state !== state) break;
			try {
				listener(state);
			} catch (error) {
				console.error("Web connection listener failed", error);
			}
		}
	}

	async #connect(): Promise<void> {
		if (this.#attempt || this.#ready || !this.#started) return;
		const attempt: Attempt = {
			abort: new AbortController(),
			startedAt: this.#now(),
			interrupted: !(this.#options.isVisible?.() ?? true),
		};
		this.#attempt = attempt;
		const giveUp = this.#after(this.#ticketMs, () => attempt.abort.abort());
		let socket: WsLike;
		try {
			const ticket = await untilAborted(this.#options.fetchTicket(attempt.abort.signal), attempt.abort.signal);
			if (this.#attempt !== attempt || !this.#started) return;
			const protocols = ["momo.v1", `ticket.${ticket}`];
			if (this.#everConnected && this.#connId) protocols.push(`resume.${this.#connId}`);
			socket = this.#options.createSocket(this.#options.url, protocols);
		} catch (error) {
			// An attempt `wake()` or `close()` abandoned is over: whatever replaced it goes on.
			if (this.#attempt !== attempt) return;
			this.#attempt = null;
			if (error instanceof UnpairedError) {
				this.#unpaired();
				return;
			}
			this.#scheduleRetry();
			return;
		} finally {
			this.#clearTimer(giveUp);
		}
		this.#socket = socket;
		socket.onmessage = event => {
			if (this.#socket === socket) this.#receive(event.data);
		};
		socket.onclose = event => {
			if (this.#socket === socket) this.#closed(event.code);
		};
		this.#helloTimer = this.#after(this.#helloMs, () => {
			if (this.#socket === socket && !this.#ready) this.#drop(4001, "no hello");
		});
	}

	/** Stop the attempt under way without counting it as a drop: its socket, if any, is closed unheard. */
	#abandonAttempt(): void {
		const attempt = this.#attempt;
		if (!attempt) return;
		this.#attempt = null;
		attempt.abort.abort();
		this.#clearTimer(this.#helloTimer);
		this.#helloTimer = null;
		this.#closeSocket(4000, "abandoned");
	}

	#receive(data: unknown): void {
		if (typeof data !== "string") return;
		let frame: unknown;
		try {
			frame = JSON.parse(data);
		} catch {
			return;
		}
		if (!isServerFrame(frame)) return;
		this.#lastInbound = this.#now();
		// Events and even the host's own pings can have been buffered before suspension. Only its reply
		// to our ping proves that the route still works in both directions.
		if (frame.t === "pong" && this.#probe) {
			this.#probe = null;
			this.#startLiveness();
			// A thawed timer alone is not evidence of a lost reply. Give the socket a round trip to
			// deliver anything buffered before sleep. Retire only overdue reads, ignoring late replies.
			let lost = false;
			for (const [id, pending] of this.#pending) {
				if (pending.due > this.#lastInbound) continue;
				this.#pending.delete(id);
				pending.reject(codedError("remote_timeout", translate("ipcError.remote_timeout")));
				lost = true;
			}
			if (lost) this.#options.onResync?.("read-timeout");
		}
		for (const resolve of this.#heard) resolve();
		this.#heard.clear();
		switch (frame.t) {
			case "hello":
				this.#hello(frame);
				return;
			case "ping":
				this.#send({ t: "pong" });
				return;
			case "pong":
				return;
			case "res": {
				const pending = this.#pending.get(frame.id);
				if (!pending) return;
				this.#pending.delete(frame.id);
				if (frame.ok) pending.resolve(frame.v);
				else pending.reject(hostError(frame.e));
				return;
			}
			case "evt":
				this.#event(frame.seq, frame.ch, frame.d);
				return;
		}
	}

	#hello(frame: Extract<WebServerFrame, { t: "hello" }>): void {
		this.#clearTimer(this.#helloTimer);
		this.#helloTimer = null;
		this.#attempt = null;
		if (frame.minClient > this.#protocol || !(frame.protocol >= this.#protocol)) {
			this.#setState("outdated");
			this.#started = false;
			this.#drop(1000, "outdated");
			this.#options.onOutdated?.();
			return;
		}
		const reconnected = this.#everConnected;
		// The host resumes a connection only when this page had every event; a call the drop failed still
		// left something unanswered, so the page loads its state again then.
		const resync = reconnected && !frame.resumed ? "missed-events" : this.#catchUp;
		this.#catchUp = null;
		this.#everConnected = true;
		this.#connId = frame.connId;
		this.#ready = true;
		this.#failures = 0;
		this.#features = frame.features;
		this.#grants = frame.grants;
		this.#hostBuild = frame.build ?? null;
		this.#lastSeq = 0;
		this.#ackedSeq = 0;
		this.#lastInbound = this.#now();
		this.setPresence(this.#options.isVisible?.() ?? true);
		if (!this.#ready) return;
		// A second hello after hidden streams were dropped must not extend the wake ping's deadline.
		if (!this.#probe) this.#startLiveness();
		this.#setState("open");
		if (!this.#ready) return;
		const waiting = [...this.#waiting];
		this.#waiting.clear();
		for (const entry of waiting) {
			this.#clearTimer(entry.timer);
			entry.run();
		}
		if (resync) this.#options.onResync?.(resync);
	}

	#event(seq: number, channel: string, data: unknown): void {
		if (seq > this.#lastSeq) this.#lastSeq = seq;
		const listeners = this.#listeners.get(channel);
		if (listeners) for (const listener of [...listeners]) listener(data);
		if (this.#ackTimer === null) {
			this.#ackTimer = this.#after(ACK_DELAY_MS, () => {
				this.#ackTimer = null;
				if (this.#lastSeq > this.#ackedSeq) {
					this.#ackedSeq = this.#lastSeq;
					this.#send({ t: "ack", seq: this.#lastSeq });
				}
			});
		}
	}

	#send(frame: WebClientFrame): void {
		if (this.#ready) this.#write(JSON.stringify(frame));
	}

	/** All writes, including presence on return, must retire a broken link even if close never fires. */
	#write(text: string): boolean {
		if (!this.#ready) return false;
		if (this.#socket?.readyState === OPEN) {
			try {
				this.#socket.send(text);
				return true;
			} catch {
				// A send can fail before the browser changes readyState.
			}
		}
		this.#drop(4000, "send failed");
		return false;
	}

	#ask(afterSleep = false): void {
		if (!this.#ready || this.#probe) return;
		this.#probe = { due: this.#now() + this.#answerMs, afterSleep };
		this.#startLiveness();
		this.#send({ t: "ping" });
	}

	#probeExpired(): void {
		const probe = this.#probe;
		if (!probe) return;
		if (!probe.afterSleep && this.#now() - probe.due > LIVENESS_TICK_MS * 2) {
			this.#probe = null;
			this.#ask(true);
		} else {
			this.#drop(4000, "no pong");
		}
	}

	/** One timer per socket. While probing it is the answer deadline, independent of any throttled idle tick. */
	#startLiveness(): void {
		this.#clearTimer(this.#livenessTimer);
		const due = this.#now() + LIVENESS_TICK_MS;
		this.#livenessTimer = this.#after(this.#probe ? this.#answerMs : LIVENESS_TICK_MS, () => {
			if (!this.#ready) return;
			if (this.#options.isVisible?.() ?? true) {
				if (this.#probe) return this.#probeExpired();
				const now = this.#now();
				const late = now - due > LIVENESS_TICK_MS * 2;
				if (late || now - this.#lastInbound >= this.#quietMs) return this.#ask(late);
				// Unrelated pushes can keep arriving even though this request never came back.
				for (const call of this.#pending.values()) if (now >= call.due) return this.#ask();
			}
			this.#startLiveness();
		});
	}

	#closeSocket(code: number, reason: string): void {
		const socket = this.#socket;
		if (!socket) return;
		this.#socket = null;
		socket.onmessage = socket.onclose = null;
		try {
			socket.close(code, reason);
		} catch {
			// Already closed.
		}
	}

	/** Close the current socket from this side and treat it as dropped. */
	#drop(code: number, reason: string): void {
		if (!this.#socket) return;
		if (this.#ready) this.#catchUp ??= "stale-link";
		this.#closeSocket(code, reason);
		this.#ended(code);
	}

	#closed(code: number): void {
		this.#socket = null;
		this.#ended(code);
	}

	#ended(code: number): void {
		if (this.#ready && (!this.#presenceVisible || this.#probe)) this.#catchUp ??= "stale-link";
		this.#ready = false;
		this.#attempt = null;
		this.#probe = null;
		this.#clearTimer(this.#helloTimer);
		this.#clearTimer(this.#livenessTimer);
		this.#clearTimer(this.#ackTimer);
		this.#helloTimer = this.#livenessTimer = this.#ackTimer = null;
		if (this.#pending.size > 0) this.#catchUp = "lost-calls";
		for (const pending of this.#pending.values()) pending.reject(new Error(translate("web.call.dropped")));
		this.#pending.clear();
		if (code === CLOSE_REVOKED) {
			this.#unpaired();
			return;
		}
		if (!this.#started) return;
		this.#scheduleRetry();
	}

	#unpaired(): void {
		this.#started = false;
		this.#setState("unpaired");
		const error = new UnpairedError();
		for (const entry of [...this.#waiting]) {
			this.#clearTimer(entry.timer);
			entry.fail(error);
		}
		this.#waiting.clear();
		this.#options.onUnpaired?.();
	}

	#scheduleRetry(): void {
		this.#setState(this.#everConnected ? "reconnecting" : "connecting");
		const failures = this.#failures++;
		const last = RETRY_MS[RETRY_MS.length - 1];
		const base =
			failures < RETRY_MS.length
				? RETRY_MS[failures]
				: (this.#options.isVisible?.() ?? true)
					? last
					: Math.min(HIDDEN_RETRY_MAX_MS, last * 2 ** (failures - RETRY_MS.length + 1));
		// Never longer than the base: a few devices, no herd to spread; the jitter only keeps them from lockstep.
		const jitter = 0.8 + (this.#options.random ?? Math.random)() * 0.2;
		if (base === 0 && this.#everConnected) {
			void this.#connect();
			return;
		}
		this.#retryTimer = this.#after(Math.round(base * jitter), () => {
			this.#retryTimer = null;
			void this.#connect();
		});
	}

	#wait(run: () => void, fail: (error: Error) => void): void {
		if (this.#state === "unpaired" || this.#state === "outdated" || this.#state === "closed") {
			fail(new Error(translate(this.#state === "unpaired" ? "web.call.unpaired" : "web.call.closed")));
			return;
		}
		const entry: Waiting = {
			run,
			fail,
			timer: this.#after(this.#connectWaitMs, () => {
				this.#waiting.delete(entry);
				// What it asked for was never read: the page reads its state again once the link is up, even on its first
				// connection (a page loaded during an outage failed its boot reads this way).
				this.#catchUp = "lost-calls";
				fail(new Error(translate("web.call.unreachable")));
			}),
		};
		this.#waiting.add(entry);
	}
}
