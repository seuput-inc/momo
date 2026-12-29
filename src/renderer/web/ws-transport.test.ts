import { describe, expect, it, vi } from "vitest";
import { IPC_COMMANDS, IPC_EVENTS } from "../../shared/ipc-types";
import { WEB_DEVICE_CHANNELS } from "../../shared/web-host";
import { WEB_PROTOCOL_VERSION, type WebClientFrame, type WebServerFrame } from "../../shared/web-protocol";
import { loadLocale, setLanguageOverride, translate } from "../lib/i18n";
import { watchPageLink } from "./link-lifecycle";
import { PageResync } from "./resync";
import { UnpairedError } from "./session";
import {
	type ResyncCause,
	type WsConnectionState,
	type WsLike,
	WsTransport,
	type WsTransportOptions,
} from "./ws-transport";

class FakeSocket implements WsLike {
	readyState = 1;
	onopen: ((event: unknown) => void) | null = null;
	onmessage: ((event: { data: unknown }) => void) | null = null;
	onclose: ((event: { code: number }) => void) | null = null;
	onerror: ((event: unknown) => void) | null = null;
	readonly sent: WebClientFrame[] = [];
	closedWith: number | null = null;
	readonly url: string;
	readonly protocols: string[];

	constructor(url: string, protocols: string[]) {
		this.url = url;
		this.protocols = protocols;
	}

	send(data: string): void {
		this.sent.push(JSON.parse(data) as WebClientFrame);
	}

	close(code?: number): void {
		this.closedWith = code ?? 1000;
		this.readyState = 3;
	}

	/** The host sends a frame. */
	serve(frame: WebServerFrame): void {
		this.onmessage?.({ data: JSON.stringify(frame) });
	}

	/** The host (or the network) closes the socket. */
	drop(code = 1006): void {
		this.readyState = 3;
		this.onclose?.({ code });
	}

	framesOf<T extends WebClientFrame["t"]>(type: T): Extract<WebClientFrame, { t: T }>[] {
		return this.sent.filter((frame): frame is Extract<WebClientFrame, { t: T }> => frame.t === type);
	}
}

class Clock {
	now = 1_000;
	#next = 1;
	readonly #timers = new Map<number, { at: number; run: () => void }>();

	setTimer = (run: () => void, ms: number): unknown => {
		const id = this.#next++;
		this.#timers.set(id, { at: this.now + ms, run });
		return id;
	};

	clearTimer = (handle: unknown): void => {
		this.#timers.delete(handle as number);
	};

	/** Advance time, firing due timers in order (each may schedule more). */
	advance(ms: number): void {
		const end = this.now + ms;
		for (;;) {
			let due: [number, { at: number; run: () => void }] | null = null;
			for (const entry of this.#timers) if (entry[1].at <= end && (!due || entry[1].at < due[1].at)) due = entry;
			if (!due) break;
			this.#timers.delete(due[0]);
			this.now = Math.max(this.now, due[1].at);
			due[1].run();
		}
		this.now = end;
	}

	get pending(): number {
		return this.#timers.size;
	}
}

const HELLO = (resumed = false, minClient = 1): WebServerFrame => ({
	t: "hello",
	protocol: 1,
	minClient,
	connId: "c1",
	resumed,
	features: { preview: true, upload: true, passkey: false },
	grants: ["workspace", "device-self"],
});

/** Let pending microtasks (the ticket fetch) run. */
const settle = async () => {
	for (let i = 0; i < 5; i++) await Promise.resolve();
};

function setup(overrides: Partial<WsTransportOptions> = {}) {
	const clock = new Clock();
	const sockets: FakeSocket[] = [];
	const log = { resync: 0, causes: [] as ResyncCause[], outdated: 0, unpaired: 0, tickets: 0 };
	const transport = new WsTransport({
		url: "wss://mac.tail.ts.net:47831/ws",
		fetchTicket: async () => `t${++log.tickets}`,
		createSocket: (url, protocols) => {
			const socket = new FakeSocket(url, protocols);
			sockets.push(socket);
			return socket;
		},
		protocol: 1,
		setTimer: clock.setTimer,
		clearTimer: clock.clearTimer,
		now: () => clock.now,
		random: () => 0.5,
		isVisible: () => true,
		onResync: cause => {
			log.resync++;
			log.causes.push(cause);
		},
		onOutdated: () => log.outdated++,
		onUnpaired: () => log.unpaired++,
		...overrides,
	});
	const states: WsConnectionState[] = [];
	transport.onState(state => states.push(state));
	const last = () => {
		const socket = sockets.at(-1);
		if (!socket) throw new Error("no socket");
		return socket;
	};
	return { transport, clock, sockets, log, states, last };
}

function phone() {
	const page = Object.assign(new EventTarget(), { visibilityState: "visible" as DocumentVisibilityState });
	const view = new EventTarget();
	const client = setup({ isVisible: () => page.visibilityState === "visible" });
	const stop = watchPageLink(client.transport, page, view);
	const visibility = (state: DocumentVisibilityState) => {
		page.visibilityState = state;
		page.dispatchEvent(new Event("visibilitychange"));
	};
	client.transport.start();
	return { ...client, page, view, stop, visibility };
}

/** The host can still answer a ping while one of its calls remains unanswered. */
function responsiveLink(socket: FakeSocket, clock: Clock) {
	let answered = 0;
	return async (seconds: number) => {
		for (let second = 0; second < seconds; second++) {
			clock.advance(1000);
			if (socket.framesOf("ping").length > answered) {
				answered++;
				socket.serve({ t: "pong" });
			}
			await settle();
		}
	};
}

describe("a paired phone returning from sleep", () => {
	it("probes an overdue boot read even under continuous pushes, without replaying work on a different tab", async () => {
		const { transport, last, clock, log } = setup();
		transport.start();
		await settle();
		const socket = last();
		socket.serve(HELLO());
		const tabs = transport.invoke(IPC_COMMANDS.GET_TABS);
		const prompt = transport.invoke(IPC_COMMANDS.RPC_COMMAND_FOR_TAB, {
			tabId: "b",
			command: { type: "prompt", message: "once" },
		});
		for (let seq = 1; seq <= 15; seq++) {
			socket.serve({ t: "evt", seq, ch: "other", d: null });
			clock.advance(1000);
		}
		expect(socket.framesOf("ping")).toHaveLength(1);
		const current = transport.invoke(IPC_COMMANDS.RPC_COMMAND_FOR_TAB, {
			tabId: "b",
			command: { type: "get_state", brief: true },
		});
		socket.serve({ t: "pong" });
		await expect(tabs).rejects.toThrow("remote_timeout");
		expect(log.causes).toEqual(["read-timeout"]);
		const [old, sent, fresh] = socket.framesOf("inv");
		socket.serve({ t: "res", id: old.id, ok: true, v: ["a"] });
		socket.serve({ t: "res", id: fresh.id, ok: true, v: { isStreaming: true } });
		socket.serve({ t: "res", id: sent.id, ok: true, v: "accepted" });
		await expect(current).resolves.toEqual({ isStreaming: true });
		await expect(prompt).resolves.toBe("accepted");
		expect(socket.framesOf("inv")).toHaveLength(3);
		transport.close();
	});

	it("lets a buffered reply land on wake before expiring a read that spanned sleep", async () => {
		const { transport, last, clock, visibility, log, stop } = phone();
		await settle();
		const socket = last();
		socket.serve(HELLO());
		const tabs = transport.invoke(IPC_COMMANDS.GET_TABS);
		visibility("hidden");
		clock.advance(60_000);
		expect(socket.framesOf("ping")).toHaveLength(0);
		visibility("visible");
		socket.serve({ t: "res", id: socket.framesOf("inv")[0].id, ok: true, v: ["a"] });
		socket.serve({ t: "pong" });
		await expect(tabs).resolves.toEqual(["a"]);
		expect(log.resync).toBe(0);
		stop();
		transport.close();
	});

	it.each([true, false])("allows the host its session list budget (slept %s)", async slept => {
		const { transport, last, clock, visibility, log, stop } = phone();
		await settle();
		const socket = last();
		socket.serve(HELLO());
		const list = transport.invoke(IPC_COMMANDS.SESSIONS_LIST, { scope: "global", device: "peer", versioned: true });
		const summaries = transport.invoke(IPC_COMMANDS.SESSION_SUMMARIES, "peer");
		const missing = transport.invoke(IPC_COMMANDS.SESSIONS_LIST, { scope: "global" });
		const results = Promise.allSettled([summaries, list, missing]);
		const [rows, status, old] = socket.framesOf("inv");
		const advance = responsiveLink(socket, clock);
		if (slept) {
			visibility("hidden");
			clock.now += 15_000;
			visibility("visible");
			socket.serve({ t: "pong" });
		} else await advance(15);
		socket.serve({ t: "res", id: status.id, ok: true, v: "ready" });
		await advance(15);
		socket.serve({ t: "res", id: rows.id, ok: true, v: ["peer"] });
		expect(log.causes).toEqual([]);
		await advance(5);
		expect(log.causes).toEqual(["read-timeout"]);
		expect(await results).toEqual([
			{ status: "fulfilled", value: "ready" },
			{ status: "fulfilled", value: ["peer"] },
			{
				status: "rejected",
				reason: expect.objectContaining({ message: expect.stringContaining("remote_timeout") }),
			},
		]);
		socket.serve({ t: "res", id: old.id, ok: true, v: ["stale"] });
		expect(log.causes).toEqual(["read-timeout"]);
		expect(socket.framesOf("inv")).toHaveLength(3);
		stop();
		transport.close();
	});

	it("retires only the overdue read after a switch and sleep, even if the old reply arrives last", async () => {
		const { transport, last, clock, visibility, log, stop } = phone();
		await settle();
		const socket = last();
		socket.serve(HELLO());
		const writes = Promise.all([
			transport.invoke(IPC_COMMANDS.RPC_COMMAND_FOR_TAB, {
				tabId: "a",
				command: { type: "prompt", message: "once" },
			}),
			transport.invoke(IPC_COMMANDS.FS_UPLOAD_TO_HOST, { tabId: "a", name: "draft.txt" }),
			transport.invoke(IPC_COMMANDS.RPC_COMMAND_FOR_TAB, { tabId: "a", command: { type: "bash", command: "pwd" } }),
		]);
		const old = transport.invoke(IPC_COMMANDS.SET_ACTIVE_TAB, { tabId: "b" });
		visibility("hidden");
		clock.now += 60_000;
		visibility("visible");
		const fresh = transport.invoke(IPC_COMMANDS.SESSION_SUMMARIES, "peer");
		socket.serve({ t: "pong" });
		await expect(old).rejects.toThrow("remote_timeout");
		const [prompt, upload, tool, stale, latest] = socket.framesOf("inv");
		socket.serve({ t: "res", id: latest.id, ok: true, v: "new" });
		socket.serve({ t: "res", id: stale.id, ok: true, v: "old" });
		for (const call of [prompt, upload, tool]) socket.serve({ t: "res", id: call.id, ok: true, v: "ok" });
		await expect(fresh).resolves.toBe("new");
		await expect(writes).resolves.toEqual(["ok", "ok", "ok"]);
		expect(socket.framesOf("inv")).toHaveLength(5);
		expect(log.causes).toEqual(["read-timeout"]);
		stop();
		transport.close();
	});

	it("recovers a missed transcript once when the socket answers pings but not the first read", async () => {
		const { transport, clock, last, sockets } = setup({ onResync: cause => resync.request(cause) });
		const rows = ["old"];
		const resync = new PageResync({
			run: async () => {
				const answer = await transport.invoke<string>(IPC_COMMANDS.RPC_COMMAND_FOR_TAB, {
					tabId: "a",
					command: { type: "get_transcript_page" },
					timeoutMs: 30_000,
				});
				rows.push(answer);
				return true;
			},
			giveUp: () => expect.fail("unexpected reload"),
			setTimer: clock.setTimer,
			clearTimer: clock.clearTimer,
		});
		transport.start();
		await settle();
		last().serve(HELLO());
		last().drop();
		await settle();
		const socket = last();
		socket.serve(HELLO(false));
		const first = socket.framesOf("inv")[0];
		const advance = responsiveLink(socket, clock);
		await advance(30);
		expect(socket.framesOf("inv")).toHaveLength(1);
		await advance(15);
		expect(socket.framesOf("inv")).toHaveLength(2);
		const retry = socket.framesOf("inv")[1];
		socket.serve({ t: "res", id: retry.id, ok: true, v: "new" });
		socket.serve({ t: "res", id: first.id, ok: true, v: "stale" });
		await settle();
		expect(rows).toEqual(["old", "new"]);
		expect(resync.passes).toBe(1);
		expect(sockets).toHaveLength(2);
		transport.close();
		expect(clock.pending).toBe(0);
	});

	it("keeps the recovery backoff and stops after three unanswered passes on an otherwise healthy link", async () => {
		const { transport, clock, last } = setup({ onResync: cause => resync.request(cause) });
		const giveUp = vi.fn();
		const resync = new PageResync({
			run: () => transport.invoke<boolean>(IPC_COMMANDS.GET_TABS),
			giveUp,
			setTimer: clock.setTimer,
			clearTimer: clock.clearTimer,
		});
		transport.start();
		await settle();
		const socket = last();
		socket.serve(HELLO());
		resync.request("read-timeout");
		const advance = responsiveLink(socket, clock);
		for (const attempt of [1, 2, 3]) {
			await advance(15);
			resync.request("read-timeout");
			expect(socket.framesOf("inv")).toHaveLength(attempt);
			await advance(2 * attempt);
		}
		await advance(20);
		expect(socket.framesOf("inv")).toHaveLength(3);
		expect(giveUp).toHaveBeenCalledExactlyOnceWith(3);
		transport.close();
	});

	it("requires a pong despite buffered pushes, releases RPCs and catches up on the replacement socket", async () => {
		const { transport, visibility, view, page, states, clock, last, log } = phone();
		await settle();
		const stale = last();
		stale.serve(HELLO());
		const pending = transport.invoke(IPC_COMMANDS.GET_TABS);
		visibility("hidden");
		clock.now += 8 * 60 * 60 * 1000;
		visibility("visible");
		expect(stale.framesOf("presence").at(-1)?.visible).toBe(true);
		expect(stale.framesOf("ping")).toHaveLength(1);
		clock.advance(1500);
		stale.serve({ t: "evt", seq: 1, ch: "old", d: null });
		stale.serve({ t: "ping" });
		view.dispatchEvent(new Event("focus"));
		page.dispatchEvent(new Event("resume"));
		view.dispatchEvent(new Event("online"));
		clock.advance(999);
		expect(stale.framesOf("ping")).toHaveLength(1);
		expect(stale.closedWith).toBeNull();
		clock.advance(1);
		expect(stale.closedWith).toBe(4000);
		await expect(pending).rejects.toThrow("dropped");
		await settle();
		expect(last().protocols).toContain("resume.c1");
		last().serve(HELLO(true));
		stale.drop(4401);
		expect(states).toEqual(["connecting", "open", "reconnecting", "open"]);
		expect(log.causes).toEqual(["lost-calls"]);
		expect(last().framesOf("inv")).toHaveLength(0);
	});

	it.each(["online", "pageshow", "focus", "resume"])("cancels a hidden backoff on %s", async event => {
		const { page, view, last, clock, log, stop } = phone();
		await settle();
		last().serve(HELLO());
		page.visibilityState = "hidden";
		for (const wait of [0, 225, 450, 900, 1800, 3600]) {
			last().drop();
			clock.advance(wait);
			await settle();
		}
		last().drop();
		const before = log.tickets;
		page.visibilityState = "visible";
		const target = event === "resume" ? page : view;
		target.dispatchEvent(Object.assign(new Event(event), { persisted: true }));
		await settle();
		expect(log.tickets).toBe(before + 1);
		last().serve(HELLO(true));
		expect(log.resync).toBe(1);
		stop();
		target.dispatchEvent(new Event(event));
		expect(last().framesOf("ping")).toHaveLength(0);
	});

	it.each([2, 3])("does not wait for the close event at readyState %i", async readyState => {
		const { view, last, log } = phone();
		await settle();
		last().serve(HELLO());
		last().readyState = readyState;
		view.dispatchEvent(new Event("focus"));
		expect(log.tickets).toBe(2);
		await settle();
		last().serve(HELLO(true));
		expect(log.resync).toBe(1);
	});

	it("abandons even a fresh handshake across pagehide, once per return", async () => {
		const { last, view, sockets } = phone();
		await settle();
		const before = last();
		before.readyState = 0;
		view.dispatchEvent(new Event("pagehide"));
		view.dispatchEvent(Object.assign(new Event("pageshow"), { persisted: true }));
		view.dispatchEvent(new Event("focus"));
		await settle();
		expect(before.closedWith).toBe(4000);
		expect(sockets).toHaveLength(2);
	});

	it("replaces an interrupted ticket without charging the new attempt for its timeout", async () => {
		const signals: AbortSignal[] = [];
		const { transport, last, clock } = setup({
			fetchTicket: signal => {
				signals.push(signal);
				return signals.length === 1 ? new Promise<string>(() => {}) : Promise.resolve("fresh");
			},
		});
		transport.start();
		transport.setPresence(false);
		transport.wake();
		await settle();
		expect(signals[0]?.aborted).toBe(true);
		last().serve(HELLO());
		clock.advance(4000);
		expect(transport.state).toBe("open");
		expect(signals).toHaveLength(2);
	});

	it("retires a socket that throws on the first write after unlock and keeps the next connection live", async () => {
		const { transport, visibility, last, clock, log } = phone();
		await settle();
		const stale = last();
		stale.serve(HELLO());
		const pending = transport.invoke(IPC_COMMANDS.GET_TABS);
		visibility("hidden");
		stale.send = () => {
			throw new Error("route gone");
		};
		visibility("visible");
		await expect(pending).rejects.toThrow("dropped");
		expect(stale.onmessage).toBeNull();
		expect(stale.onclose).toBeNull();
		expect(log.tickets).toBe(2);
		await settle();
		last().serve(HELLO(true));
		clock.advance(5000);
		expect(last().framesOf("ping")).toHaveLength(1);
	});

	it("keeps retry and open notifications working when an earlier listener throws", async () => {
		const { transport, last } = phone();
		await settle();
		last().serve(HELLO());
		const error = vi.spyOn(console, "error").mockImplementation(() => {});
		const badge = vi.fn();
		try {
			transport.onState(() => {
				throw new Error("subscriber failed");
			});
			transport.onState(badge);
			last().drop();
			await settle();
			last().serve(HELLO(true));
			expect(badge.mock.calls).toEqual([["reconnecting"], ["open"]]);
			expect(error).toHaveBeenCalledTimes(2);
		} finally {
			error.mockRestore();
		}
	});

	it("resumes streams after freeze without visibilitychange and keeps a responsive socket", async () => {
		const { last, page, clock } = phone();
		await settle();
		last().serve(HELLO());
		page.dispatchEvent(new Event("freeze"));
		clock.now += 30_000;
		page.dispatchEvent(new Event("resume"));
		expect(
			last()
				.framesOf("presence")
				.map(frame => frame.visible),
		).toEqual([true, false, true]);
		expect(last().framesOf("ping")).toHaveLength(1);
		last().serve({ t: "pong" });
		clock.advance(3000);
		expect(last().closedWith).toBeNull();
	});
});

describe("WsTransport", () => {
	it("opens with the ticket subprotocol and is open after hello", async () => {
		const { transport, last, states } = setup();
		transport.start();
		await settle();
		expect(last().url).toBe("wss://mac.tail.ts.net:47831/ws");
		expect(last().protocols).toEqual(["momo.v1", "ticket.t1"]);
		expect(transport.state).toBe("connecting");
		last().serve(HELLO());
		expect(transport.state).toBe("open");
		expect(states).toEqual(["connecting", "open"]);
		expect(transport.features?.upload).toBe(true);
		expect(transport.grants).toEqual(["workspace", "device-self"]);
		expect(last().framesOf("presence")).toEqual([{ t: "presence", visible: true }]);
	});

	it("answers an invoke with its result, and a failure with the code Electron would carry", async () => {
		const { transport, last } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		const ok = transport.invoke<string>("sessions:list", "global");
		const failed = transport.invoke("fs:read", "/x");
		const coded = transport.invoke("sessions:rename", "x", "y");
		const [first, second, third] = last().framesOf("inv");
		expect(first).toEqual({ t: "inv", id: 1, requestId: expect.any(String), ch: "sessions:list", a: ["global"] });
		expect(first?.requestId).not.toBe(second?.requestId);
		last().serve({ t: "res", id: first?.id ?? 0, ok: true, v: "list" });
		last().serve({ t: "res", id: second?.id ?? 0, ok: false, e: { message: "missing", code: "file_not_found" } });
		// A `codedError` thrown in main reaches the page with its marker already in the message: it is not doubled.
		last().serve({
			t: "res",
			id: third?.id ?? 0,
			ok: false,
			e: { message: "[invalid_session_path] Invalid session path", code: "invalid_session_path" },
		});
		await expect(ok).resolves.toBe("list");
		await expect(failed).rejects.toThrow("[file_not_found] missing");
		await expect(coded).rejects.toThrow(/^\[invalid_session_path\] Invalid session path$/);
	});

	it("shows a refusal without a code the page has no words for", async () => {
		const { transport, last } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		const failed = transport.invoke("bots:command", {});
		const [frame] = last().framesOf("inv");
		last().serve({
			t: "res",
			id: frame?.id ?? 0,
			ok: false,
			e: { message: "No such item", code: "tool_error" as never },
		});
		await expect(failed).rejects.toThrow(/^No such item$/);
	});

	it("two pages of one device do not identify their first invokes by their shared reply counter", async () => {
		const pages = [setup(), setup()];
		for (const { transport } of pages) transport.start();
		await settle();
		const ids: string[] = [];
		for (const { transport, last } of pages) {
			last().serve(HELLO());
			const answer = transport.invoke(IPC_COMMANDS.MODEL_SETUP_RUN, {});
			const frame = last().framesOf("inv")[0];
			if (!frame) throw new Error("no invoke");
			expect(frame.id).toBe(1);
			ids.push(frame.requestId);
			last().serve({ t: "res", id: frame.id, ok: true, v: null });
			await answer;
		}
		expect(new Set(ids).size).toBe(2);
	});

	it("holds calls made before the link is up and sends them after hello", async () => {
		const { transport, last } = setup();
		transport.start();
		const early = transport.invoke<number>("x:y");
		await settle();
		expect(last().framesOf("inv")).toEqual([]);
		last().serve(HELLO());
		expect(last().framesOf("inv")).toHaveLength(1);
		last().serve({ t: "res", id: 1, ok: true, v: 7 });
		await expect(early).resolves.toBe(7);
	});

	it("fails a held call when the host stays unreachable", async () => {
		const { transport, clock } = setup({ connectWaitMs: 5000 });
		transport.start();
		const early = transport.invoke("x:y");
		clock.advance(5001);
		await expect(early).rejects.toThrow("not reachable");
	});

	it("reads its state again on its first connection when a call failed waiting for it (a page loaded offline)", async () => {
		const { transport, last, clock, log } = setup({ connectWaitMs: 5000 });
		transport.start();
		const early = transport.invoke("tabs:list");
		clock.advance(5001);
		await expect(early).rejects.toThrow("not reachable");
		await settle();
		last().serve(HELLO());
		expect(log.causes).toEqual(["lost-calls"]);
	});

	it("does not read its state again on a first connection nothing missed", async () => {
		const { transport, last, log } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		expect(log.causes).toEqual([]);
	});

	it("rejects a request over the frame limit without sending it", async () => {
		const { transport, last } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		await expect(transport.invoke("big", "x".repeat(1_100_000))).rejects.toThrow(/\[invalid_content\].*1 MB/);
		expect(last().framesOf("inv")).toEqual([]);
	});

	it("delivers events to channel listeners and acks the last seq once", async () => {
		const { transport, last, clock } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		const seen: unknown[] = [];
		const off = transport.on("tab:status", data => seen.push(data));
		last().serve({ t: "evt", seq: 1, ch: "tab:status", d: { a: 1 } });
		last().serve({ t: "evt", seq: 2, ch: "tab:status", d: { a: 2 } });
		last().serve({ t: "evt", seq: 3, ch: "other", d: null });
		expect(seen).toEqual([{ a: 1 }, { a: 2 }]);
		expect(last().framesOf("ack")).toEqual([]);
		clock.advance(200);
		expect(last().framesOf("ack")).toEqual([{ t: "ack", seq: 3 }]);
		off();
		last().serve({ t: "evt", seq: 4, ch: "tab:status", d: { a: 3 } });
		expect(seen).toHaveLength(2);
	});

	it("sends fire-and-forget frames only while open, and answers a ping", async () => {
		const { transport, last } = setup();
		transport.send("early");
		transport.start();
		await settle();
		last().serve(HELLO());
		transport.send("runtime:report", { a: 1 });
		last().serve({ t: "ping" });
		expect(last().framesOf("snd")).toEqual([{ t: "snd", ch: "runtime:report", a: [{ a: 1 }] }]);
		expect(last().framesOf("pong")).toHaveLength(1);
		transport.setPresence(false);
		expect(last().framesOf("presence").at(-1)).toEqual({ t: "presence", visible: false });
	});

	it("reconnects at once, then after 0.25, 0.5 and 1 s, then every second while seen, and resets after a hello", async () => {
		const { transport, clock, sockets, last } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		last().drop();
		expect(transport.state).toBe("reconnecting");
		// random() is 0.5: each wait is 90 % of its base (the jitter only shortens it).
		for (const expected of [0, 225, 450, 900, 900, 900]) {
			const before = sockets.length;
			if (expected > 0) {
				clock.advance(expected - 1);
				await settle();
				expect(sockets.length).toBe(before);
			}
			clock.advance(expected > 0 ? 1 : 0);
			await settle();
			expect(sockets.length).toBe(before + 1);
			last().drop();
		}
		clock.advance(900);
		await settle();
		last().serve(HELLO(true));
		last().drop();
		const count = sockets.length;
		clock.advance(0);
		await settle();
		expect(sockets.length).toBe(count + 1);
	});

	it("waits longer, up to 8 s, while the page is hidden", async () => {
		let visible = true;
		const { transport, clock, sockets, last } = setup({ isVisible: () => visible });
		transport.start();
		await settle();
		last().serve(HELLO());
		visible = false;
		last().drop();
		const waits: number[] = [];
		for (let i = 0; i < 7; i++) {
			const before = sockets.length;
			let waited = 0;
			while (sockets.length === before) {
				clock.advance(25);
				waited += 25;
				await settle();
			}
			waits.push(waited);
			last().drop();
		}
		// 90 % of 0, 0.25, 0.5, 1, 2, 4 and 8 s, to the 25 ms step.
		expect(waits).toEqual([25, 225, 450, 900, 1800, 3600, 7200]);
	});

	it("gives up on a ticket the network never answers and tries again", async () => {
		const signals: AbortSignal[] = [];
		const { transport, clock, sockets } = setup({
			fetchTicket: signal => {
				signals.push(signal);
				// The first request went out on a route that died: no answer, ever.
				return signals.length === 1 ? new Promise<string>(() => {}) : Promise.resolve("t2");
			},
		});
		transport.start();
		await settle();
		clock.advance(3999);
		await settle();
		expect(sockets).toHaveLength(0);
		clock.advance(1);
		await settle();
		expect(signals[0]?.aborted).toBe(true);
		expect(transport.state).toBe("connecting");
		clock.advance(0);
		await settle();
		expect(sockets).toHaveLength(1);
		expect(sockets[0]?.protocols).toContain("ticket.t2");
	});

	it("asks for a resync only on a reconnect that lost events", async () => {
		const { transport, clock, last, log } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		expect(log.resync).toBe(0);
		last().drop();
		clock.advance(600);
		await settle();
		last().serve(HELLO(false));
		expect(log.resync).toBe(1);
		last().drop();
		clock.advance(600);
		await settle();
		last().serve(HELLO(true));
		expect(log.resync).toBe(1);
		expect(log.causes).toEqual(["missed-events"]);
	});

	it("offers the last connection's id on a reconnect, and resyncs a resumed link that failed a call", async () => {
		const { transport, clock, last, log } = setup();
		transport.start();
		await settle();
		expect(last().protocols).toEqual(["momo.v1", "ticket.t1"]);
		last().serve(HELLO());
		last().drop();
		clock.advance(600);
		await settle();
		expect(last().protocols).toEqual(["momo.v1", "ticket.t2", "resume.c1"]);
		last().serve(HELLO(true));
		expect(log.resync).toBe(0);
		// A call in flight when the link drops is lost: the host's resume cannot answer it.
		const call = transport.invoke("tabs:list").catch((error: Error) => error.message);
		last().drop();
		expect(await call).toBe("The link to the computer dropped");
		clock.advance(600);
		await settle();
		last().serve(HELLO(true));
		expect(log.resync).toBe(1);
		// The next clean resume needs nothing again.
		last().drop();
		clock.advance(600);
		await settle();
		last().serve(HELLO(true));
		expect(log.resync).toBe(1);
		expect(log.causes).toEqual(["lost-calls"]);
	});

	it("fails calls in flight when the link drops, and sends later ones after the reconnect", async () => {
		const { transport, clock, last } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		const inflight = transport.invoke("a:b");
		last().drop();
		await expect(inflight).rejects.toThrow("dropped");
		const later = transport.invoke<string>("c:d");
		clock.advance(600);
		await settle();
		last().serve(HELLO());
		expect(last().framesOf("inv")).toHaveLength(1);
		last().serve({ t: "res", id: 2, ok: true, v: "ok" });
		await expect(later).resolves.toBe("ok");
	});

	it("wake() retries at once instead of waiting out the backoff", async () => {
		const { transport, clock, sockets, last } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		// Four quick failures: the next wait is a second.
		for (const wait of [0, 225, 450, 900]) {
			last().drop();
			clock.advance(wait);
			await settle();
		}
		last().drop();
		clock.advance(100);
		await settle();
		const before = sockets.length;
		transport.wake();
		await settle();
		expect(sockets.length).toBe(before + 1);
	});

	it("wake() abandons an attempt that has waited over a second for its ticket, and leaves a fresh one alone", async () => {
		const signals: AbortSignal[] = [];
		const { transport, clock, sockets } = setup({
			fetchTicket: signal => {
				signals.push(signal);
				return signals.length === 1 ? new Promise<string>(() => {}) : Promise.resolve(`t${signals.length}`);
			},
		});
		transport.start();
		await settle();
		clock.advance(500);
		transport.wake();
		await settle();
		expect(signals).toHaveLength(1);
		clock.advance(600);
		// The network is back (online, visible): the request sent on the old route will never be answered.
		transport.wake();
		await settle();
		expect(signals[0]?.aborted).toBe(true);
		expect(sockets).toHaveLength(1);
		expect(sockets[0]?.protocols).toContain("ticket.t2");
		// The abandoned attempt's own deadline passes without starting a third.
		clock.advance(4000);
		await settle();
		expect(signals).toHaveLength(2);
	});

	it("wake() on an open link asks the host and drops the link when nothing answers", async () => {
		const { transport, clock, sockets, last } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		const first = last();
		transport.wake();
		expect(first.framesOf("ping")).toHaveLength(1);
		clock.advance(2000);
		expect(first.closedWith).toBeNull();
		clock.advance(1000);
		expect(first.closedWith).toBe(4000);
		expect(transport.state).toBe("reconnecting");
		clock.advance(0);
		await settle();
		expect(sockets.length).toBe(2);
	});

	it("wake() on a link that answers keeps it", async () => {
		const { transport, clock, last } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		const first = last();
		clock.advance(1);
		transport.wake();
		last().serve({ t: "pong" });
		clock.advance(4000);
		expect(first.closedWith).toBeNull();
		expect(transport.state).toBe("open");
	});

	it("answered() resolves only once the host is heard after the call: a question on an open link, then its answer", async () => {
		const { transport, last } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		let heard = false;
		void transport.answered().then(() => {
			heard = true;
		});
		expect(last().framesOf("ping")).toHaveLength(1);
		await settle();
		expect(heard).toBe(false);
		last().serve({ t: "pong" });
		await settle();
		expect(heard).toBe(true);
	});

	it("shares an unanswered probe across wakes and callers, then receives events and calls on the resumed link", async () => {
		const { transport, clock, sockets, last } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		const dead = last();
		const seen: unknown[] = [];
		transport.on(IPC_EVENTS.TAB_LIST_CHANGED, data => seen.push(data));
		const answers = [transport.answered()];
		for (let i = 0; i < 2; i++) {
			clock.advance(1000);
			transport.setPresence(true);
			transport.wake();
			answers.push(transport.answered());
		}
		expect(dead.framesOf("ping")).toHaveLength(1);
		let heard = false;
		void Promise.all(answers).then(() => {
			heard = true;
		});
		clock.advance(1000);
		await settle();
		expect(dead.closedWith).toBe(4000);
		expect(heard).toBe(false);
		clock.advance(0);
		await settle();
		expect(sockets).toHaveLength(2);
		expect(heard).toBe(false);
		last().serve(HELLO(true));
		await settle();
		expect(heard).toBe(true);
		last().serve({ t: "evt", seq: 1, ch: IPC_EVENTS.TAB_LIST_CHANGED, d: { tabs: [], closed: ["finished-tab"] } });
		expect(seen).toEqual([{ tabs: [], closed: ["finished-tab"] }]);
		const tabs = transport.invoke(IPC_COMMANDS.GET_TABS);
		const [request] = last().framesOf("inv");
		expect(request?.ch).toBe(IPC_COMMANDS.GET_TABS);
		last().serve({ t: "res", id: request?.id ?? 0, ok: true, v: [] });
		await expect(tabs).resolves.toEqual([]);
	});

	it("answered() asked while the link is down asks nothing and resolves with the first hello", async () => {
		const { transport, last } = setup();
		let heard = false;
		void transport.answered().then(() => {
			heard = true;
		});
		transport.start();
		await settle();
		expect(last().sent).toEqual([]);
		expect(heard).toBe(false);
		last().serve(HELLO());
		await settle();
		expect(heard).toBe(true);
	});

	it("asks after 5 s of silence while seen, and drops a link that leaves the question unanswered 2.5 s", async () => {
		const { transport, clock, last } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		const socket = last();
		clock.advance(4999);
		expect(socket.framesOf("ping")).toHaveLength(0);
		clock.advance(1);
		expect(socket.framesOf("ping")).toHaveLength(1);
		clock.advance(2000);
		expect(socket.closedWith).toBeNull();
		clock.advance(1000);
		expect(socket.closedWith).toBe(4000);
		expect(transport.state).toBe("reconnecting");
	});

	it("keeps a link that answers or keeps talking", async () => {
		const { transport, clock, last } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		const socket = last();
		for (let i = 0; i < 10; i++) {
			clock.advance(4000);
			socket.serve({ t: "evt", seq: i + 1, ch: "x", d: null });
		}
		expect(socket.framesOf("ping")).toHaveLength(0);
		clock.advance(6000);
		socket.serve({ t: "pong" });
		clock.advance(4000);
		expect(socket.closedWith).toBeNull();
	});

	it("judges nothing while hidden, and asks at once on a tick that fires late because the phone slept", async () => {
		let visible = true;
		const { transport, clock, last } = setup({ isVisible: () => visible });
		transport.start();
		await settle();
		last().serve(HELLO());
		const socket = last();
		visible = false;
		clock.advance(60_000);
		expect(socket.framesOf("ping")).toHaveLength(0);
		expect(socket.closedWith).toBeNull();
		visible = true;
		// The device slept for ten minutes: the next tick runs late and asks instead of judging the silence.
		clock.now += 600_000;
		clock.advance(1);
		expect(socket.framesOf("ping")).toHaveLength(1);
		expect(socket.closedWith).toBeNull();
		socket.serve({ t: "pong" });
		clock.advance(4000);
		expect(socket.closedWith).toBeNull();
	});

	it("gives a pre-sleep probe a fresh answer window, but repeated late ticks cannot keep a silent socket", async () => {
		const { transport, clock, last } = setup();
		transport.start();
		await settle();
		const socket = last();
		socket.serve(HELLO());
		transport.wake();
		clock.now += 600_000;
		clock.advance(0);
		expect(socket.closedWith).toBeNull();
		expect(socket.framesOf("ping")).toHaveLength(2);
		clock.now += 4000;
		clock.advance(0);
		expect(socket.closedWith).toBe(4000);
		expect(transport.state).toBe("reconnecting");
	});

	it("does not charge time spent hidden against a probe when the page returns", async () => {
		let visible = true;
		const { transport, clock, last } = setup({ isVisible: () => visible });
		transport.start();
		await settle();
		const socket = last();
		socket.serve(HELLO());
		transport.wake();
		visible = false;
		transport.setPresence(false);
		clock.advance(60_000);
		visible = true;
		transport.setPresence(true);
		transport.wake();
		clock.advance(2000);
		expect(socket.closedWith).toBeNull();
		socket.serve({ t: "pong" });
		clock.advance(4000);
		expect(socket.closedWith).toBeNull();
	});

	it("treats a 4401 close as an unpaired device and stops retrying", async () => {
		const { transport, clock, sockets, last, log } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		last().drop(4401);
		expect(transport.state).toBe("unpaired");
		expect(log.unpaired).toBe(1);
		clock.advance(60_000);
		await settle();
		expect(sockets).toHaveLength(1);
		await expect(transport.invoke("a:b")).rejects.toThrow("not paired");
	});

	it("words a failed call in the page's language: a toast shows this message", async () => {
		await loadLocale("ko");
		setLanguageOverride("ko");
		try {
			const { transport, last } = setup();
			transport.start();
			await settle();
			last().serve(HELLO());
			const call = transport.invoke("tabs:list").catch((error: Error) => error.message);
			last().drop();
			expect(await call).toBe(translate("web.call.dropped"));
			expect(await call).not.toContain("computer");
		} finally {
			setLanguageOverride(null);
		}
	});

	it("treats a refused ticket as an unpaired device", async () => {
		const { transport, sockets, log, states } = setup({
			fetchTicket: async () => {
				throw new UnpairedError();
			},
		});
		transport.start();
		await settle();
		expect(sockets).toHaveLength(0);
		expect(states.at(-1)).toBe("unpaired");
		expect(log.unpaired).toBe(1);
	});

	it("retries when the ticket request itself fails", async () => {
		let attempts = 0;
		const { transport, clock, sockets } = setup({
			fetchTicket: async () => {
				attempts++;
				if (attempts === 1) throw new Error("offline");
				return "t";
			},
		});
		transport.start();
		await settle();
		expect(sockets).toHaveLength(0);
		clock.advance(600);
		await settle();
		expect(sockets).toHaveLength(1);
	});

	it("gets a fresh ticket without another wake when constructing a socket throws", async () => {
		const { transport, clock, last, sockets } = setup({
			createSocket: (url, protocols) => {
				if (protocols.includes("ticket.t2")) throw new Error("socket unavailable");
				const socket = new FakeSocket(url, protocols);
				sockets.push(socket);
				return socket;
			},
		});
		transport.start();
		await settle();
		last().serve(HELLO());
		last().drop();
		clock.advance(0);
		await settle();
		expect(transport.state).toBe("reconnecting");
		expect(sockets).toHaveLength(1);
		clock.advance(250);
		await settle();
		expect(last().protocols).toEqual(["momo.v1", "ticket.t3", "resume.c1"]);
		last().serve(HELLO(true));
		expect(transport.state).toBe("open");
	});

	it("reports an outdated page when the host's minimum client is newer", async () => {
		const { transport, last, log, clock, sockets } = setup();
		transport.start();
		await settle();
		last().serve(HELLO(false, 2));
		expect(transport.state).toBe("outdated");
		expect(log.outdated).toBe(1);
		clock.advance(60_000);
		await settle();
		expect(sockets).toHaveLength(1);
	});

	it("does not send an invoke to an older host that ignores its request id", async () => {
		const { transport, last } = setup({ protocol: 4 });
		transport.start();
		await settle();
		last().serve(HELLO());
		expect(transport.state).toBe("outdated");
		await expect(transport.invoke(IPC_COMMANDS.MODEL_SETUP_RUN, {})).rejects.toThrow();
		expect(last().framesOf("inv")).toEqual([]);
	});

	it("speaks protocol 6, and a page one protocol apart from its host (v4/v5: device prefs, v5/v6: tool output deltas) sends nothing", async () => {
		expect(WEB_PROTOCOL_VERSION).toBe(6);
		const hello = (version: number): WebServerFrame => ({
			...(HELLO() as Extract<WebServerFrame, { t: "hello" }>),
			protocol: version,
			minClient: version,
		});
		for (const [page, host] of [
			[4, 5],
			[5, 4],
			[5, 6],
			[6, 5],
		] as const) {
			const { transport, last, log, clock } = setup({ protocol: page });
			transport.start();
			await settle();
			// Asked before the host's hello: held, never sent, and failed once the wait for a link runs out.
			const early = transport.invoke(WEB_DEVICE_CHANNELS.UI_PREFS_SET, { key: "usagePopover", value: {} });
			last().serve(hello(host));
			expect(transport.state).toBe("outdated");
			expect(log.outdated).toBe(1);
			clock.advance(60_000);
			await expect(early).rejects.toThrow();
			await expect(transport.invoke(WEB_DEVICE_CHANNELS.UI_PREFS_SET, { key: "theme" })).rejects.toThrow();
			expect(last().framesOf("inv")).toEqual([]);
		}
	});

	it("closes a socket that never says hello and tries again", async () => {
		const { transport, clock, sockets } = setup({ helloMs: 3000 });
		transport.start();
		await settle();
		clock.advance(3001);
		expect(sockets[0]?.closedWith).toBe(4001);
		clock.advance(600);
		await settle();
		expect(sockets).toHaveLength(2);
	});

	it("ignores frames that are not JSON frames", async () => {
		const { transport, last } = setup();
		transport.start();
		await settle();
		last().onmessage?.({ data: "not json" });
		last().onmessage?.({ data: 42 });
		last().onmessage?.({ data: JSON.stringify({ nope: true }) });
		last().serve(HELLO());
		expect(transport.state).toBe("open");
	});

	it("close() ends it for good", async () => {
		const { transport, clock, sockets, last } = setup();
		transport.start();
		await settle();
		last().serve(HELLO());
		transport.close();
		expect(transport.state).toBe("closed");
		clock.advance(60_000);
		await settle();
		expect(sockets).toHaveLength(1);
		await expect(transport.invoke("a:b")).rejects.toThrow("closed");
	});
});
