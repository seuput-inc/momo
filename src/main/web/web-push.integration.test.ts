/**
 * Web Push end to end on the host: the real WebHost (server, router, device store, VAPID store, sender, notifier)
 * and the real SidecarPool, with a fake omp per tab and a fake push service where the network would be. A phone
 * pairs over HTTP, subscribes through `POST /api/push`, and connects a WebSocket; a tab finishing or asking then
 * produces exactly the pushes the rules allow. Only Electron, omp and the push service are faked.
 */
import { createECDH, randomBytes } from "node:crypto";
import { EventEmitter, once } from "node:events";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer, type Server } from "node:http";
import { createRequire } from "node:module";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { WebSocket } from "ws";
import { WEB_PAIRING_REQUEST, type WebPairingRequest } from "../../shared/mobile-web";
import { WEB_DEVICE_CHANNELS } from "../../shared/web-host";
import type { WebPushPayload, WebPushStateResponse } from "../../shared/web-push";
import { core } from "../core/process";
import { SidecarPool } from "../sidecar-pool";
import type { SidecarLike } from "../sidecar-types";
import type { ClientWindow } from "./client-window";
import { IPC_POLICY } from "./ipc-policy";
import { IpcRegistry, type IpcShell } from "./ipc-registry";
import { coreTransport, PushSender, type PushTransport } from "./push";
import { captureWebPush, PushTestClock } from "./test-web-devices";
import { WebHost } from "./web-host";
import { COMPLETION_DEBOUNCE_MS } from "./web-push-notifier";

/** A stand-in for one tab's omp: only what the pool listens to. */
class FakeOmp extends EventEmitter {
	currentStatus = "asleep";
	statusFromLink = false;
	constructor(public cwd: string) {
		super();
	}
	get status() {
		return this.currentStatus;
	}
	adoptCwd(): boolean {
		return false;
	}
	start(): void {
		this.emitStatus("starting");
	}
	restart(): void {
		this.emitStatus("starting");
	}
	kill(): void {}
	dispose(): void {
		this.removeAllListeners();
	}
	whenExited(): Promise<void> {
		return Promise.resolve();
	}
	async sendSideChannel(): Promise<void> {}
	emitStatus(status: string): void {
		this.currentStatus = status;
		this.emit("status", { status, cwd: this.cwd });
	}
	startTurn(): void {
		this.emit("events", [{ type: "agent_start" }]);
	}
	endTurn(reply: string, stopReason = "stop"): void {
		this.emit("events", [
			{ type: "agent_end", messages: [{ role: "assistant", content: [{ type: "text", text: reply }], stopReason }] },
		]);
	}
	ask(id: string, title: string): void {
		this.emit("extensionUi", { type: "extension_ui_request", id, method: "confirm", title, message: "" });
	}
}

function fakeWindow(id: number): ClientWindow {
	const emitter = new EventEmitter();
	return {
		webContents: { id, send: () => undefined },
		isDestroyed: () => false,
		once: (event: "closed", listener: () => void) => emitter.once(event, listener),
		removeListener: (event: "closed", listener: () => void) => emitter.removeListener(event, listener),
	};
}

interface PushCall {
	endpoint: string;
	payload: WebPushPayload;
	ttl: number;
	urgency: string;
}

let userData: string;
let staticRoot: string;
let host: WebHost;
let pool: SidecarPool;
let omps: FakeOmp[];
let port: number;
let sockets: WebSocket[];
let calls: PushCall[];
let pushStatus: number;
let beforePushReply: (() => Promise<void>) | undefined;
let received: { path: string | undefined; ttl: string; urgency: string; body: Buffer }[];
let pushService: Server;
const pending: Promise<unknown>[] = [];
let clock: PushTestClock;

const origin = () => `http://127.0.0.1:${port}`;
/** The secret path prefix of serve's target, and the identity headers serve adds to every request it forwards. */
const SECRET = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQ";
const IDENTITY = { "tailscale-user-login": "me@example.com", "x-forwarded-for": "100.64.0.9" };
const language = { current: "en" as "en" | "ko" };

function advance(ms: number) {
	return clock.advance(ms, () => host.notifier.flush());
}

async function flush(): Promise<void> {
	await host.notifier.flush();
	await Promise.all(pending.splice(0));
	await host.devices.flush();
}

/** Resolves once `done(frames)` holds: checked now and again on each frame the socket brings, never by a count of turns. */
function arrived(socket: WebSocket, frames: unknown[], done: (frames: unknown[]) => boolean): Promise<void> {
	return new Promise(settle => {
		if (done(frames)) return settle();
		const check = () => {
			if (!done(frames)) return;
			socket.off("message", check);
			settle();
		};
		socket.on("message", check);
	});
}

const isAnswer = (id: number) => (frame: unknown) =>
	(frame as { t?: string; id?: number }).t === "res" && (frame as { id?: number }).id === id;

async function startHost(captureTransport = true) {
	userData = mkdtempSync(join(tmpdir(), "web-push-it-"));
	staticRoot = mkdtempSync(join(tmpdir(), "web-push-static-"));
	mkdirSync(join(staticRoot, "assets"));
	writeFileSync(join(staticRoot, "web.html"), "<!doctype html>");
	omps = [];
	sockets = [];
	calls = [];
	pushStatus = 201;
	beforePushReply = undefined;
	received = [];
	clock = new PushTestClock();
	await core().call("clock.manual", { nowMs: 0 });
	language.current = "en";
	pool = new SidecarPool(cwd => {
		const omp = new FakeOmp(cwd);
		omps.push(omp);
		return omp as unknown as SidecarLike;
	});
	const ipc = new IpcRegistry({ handle: () => {}, on: () => {} });
	await ipc.routeShell(
		{
			channels: [{ channel: "web-push:test", dir: "invoke" }],
			routes: () => core().call("ipc.start", { policy: IPC_POLICY, userData }),
			call: invokeNative,
		},
		IPC_POLICY,
	);
	pushService = createServer(async (request, response) => {
		const chunks: Buffer[] = [];
		for await (const chunk of request) chunks.push(Buffer.from(chunk));
		received.push({
			path: request.url,
			ttl: String(request.headers.ttl),
			urgency: String(request.headers.urgency),
			body: Buffer.concat(chunks),
		});
		await beforePushReply?.();
		response.writeHead(pushStatus).end();
	});
	pushService.listen(0, "127.0.0.1");
	await once(pushService, "listening");
	const pushOrigin = `http://127.0.0.1:${(pushService.address() as AddressInfo).port}`;
	const sender = coreTransport(userData);
	const transport: PushTransport = {
		send: (subscription, body, options) => {
			calls.push({
				endpoint: subscription.endpoint,
				payload: JSON.parse(body) as WebPushPayload,
				ttl: options.ttl,
				urgency: options.urgency,
			});
			const endpoint = `${pushOrigin}${new URL(subscription.endpoint).pathname}`;
			const delivery = sender.send({ ...subscription, endpoint }, body, options);
			pending.push(delivery);
			return delivery;
		},
	};
	const desktop: ClientWindow = {
		webContents: {
			id: 1,
			send: (channel: string, payload: unknown) => {
				if (channel !== WEB_PAIRING_REQUEST) return;
				const request = payload as WebPairingRequest;
				queueMicrotask(() => host.confirmations.respond({ id: request.id, approve: true }));
			},
		},
		isDestroyed: () => false,
		once: () => undefined,
		removeListener: () => undefined,
	};
	host = new WebHost({
		ipc,
		userData,
		staticRoot: () => staticRoot,
		desktopWindows: () => [desktop],
		tabs: { activeTab: () => null, cwd: () => null, facts: tabId => pool.tabFacts(tabId), resnapshot: () => {} },
		openMedia: async () => new Response(null, { status: 404 }),
		shell: { openPath: async () => {}, reveal: () => {}, openPageExternal: async () => {} },
		allowedUsers: () => ["me@example.com"],
		confirmNewDevices: () => false,
		whois: async () => null,
		onUnpairedAuth: () => undefined,
		language: () => language.current,
		...(captureTransport
			? {
					pushCapture: captureWebPush({
						clock,
						devices: () => host.devices,
						visible: id => host.router.isDeviceVisible(id),
						sender: new PushSender(transport),
					}),
				}
			: {}),
		pushTimers: clock,
	});
	({ port } = await host.start({ port: 0 }));
	host.server.configure({ host: "127.0.0.1", publicPort: port, secure: false, servePrefix: SECRET });
	pool.observeTabs(activity => host.tabActivity(activity));
}

afterEach(async () => {
	for (const socket of sockets) socket.terminate();
	await flush();
	pushService.close();
	await host.stop();
	host.disposeIpc();
	await core().call("clock.real", {});
	// A store's atomic write may still land after stop; on Windows that fails the rm with ENOTEMPTY, so retry.
	rmSync(userData, { recursive: true, force: true, maxRetries: 5 });
	rmSync(staticRoot, { recursive: true, force: true, maxRetries: 5 });
});

function post(path: string, body: unknown, headers: Record<string, string> = {}) {
	return fetch(`http://127.0.0.1:${port}/${SECRET}${path}`, {
		method: "POST",
		headers: {
			"content-type": "application/json",
			origin: origin(),
			"user-agent": "TestBrowser/1.0",
			...IDENTITY,
			...headers,
		},
		body: JSON.stringify(body),
	});
}

function subscriptionBody() {
	const ecdh = createECDH("prime256v1");
	ecdh.generateKeys();
	return {
		endpoint: `https://push.example.com/send/${randomBytes(6).toString("hex")}`,
		keys: { p256dh: ecdh.getPublicKey().toString("base64url"), auth: randomBytes(16).toString("base64url") },
	};
}

/** A paired phone that subscribed and is connected with its page in the foreground or the background. */
async function phone(
	options: { visible: boolean; connect?: boolean; push?: Record<string, unknown> } = { visible: false },
) {
	const paired = await post("/api/pair", { name: "Test phone" });
	expect(paired.status).toBe(200);
	const cookie = (paired.headers.get("set-cookie") ?? "").split(";")[0] ?? "";
	const { deviceId } = (await paired.json()) as { deviceId: string };
	const subscription = subscriptionBody();
	const state = await post("/api/push", { subscription, ...options.push }, { cookie });
	expect(state.status).toBe(200);
	// The subscription is the core's record: main's copy has it once the core's event is in.
	await host.devices.flush();
	let socket: WebSocket | null = null;
	const frames: unknown[] = [];
	if (options.connect !== false) {
		const ticket = (await (await post("/api/session", {}, { cookie })).json()) as { ticket: string };
		const opened = Promise.withResolvers<WebSocket>();
		const ws = new WebSocket(`ws://127.0.0.1:${port}/${SECRET}/ws`, ["momo.v1", `ticket.${ticket.ticket}`], {
			headers: { origin: origin(), cookie, "user-agent": "TestBrowser/1.0", ...IDENTITY },
		});
		sockets.push(ws);
		ws.on("message", data => frames.push(JSON.parse(data.toString())));
		ws.once("open", () => opened.resolve(ws));
		ws.once("error", opened.reject);
		socket = await opened.promise;
		// The hello comes once the router holds the connection.
		await arrived(socket, frames, received => received.length > 0);
		expect(host.router.isConnected(deviceId)).toBe(true);
		socket.send(JSON.stringify({ t: "presence", visible: options.visible }));
		// The core refuses an unknown channel itself, so its answer can beat the `web.conns` that carries the presence
		// to main. A call main answers (`web.reply`) leaves only after every core message sent before it was handled.
		socket.send(JSON.stringify({ t: "inv", id: 9000, ch: WEB_DEVICE_CHANNELS.UI_PREFS_GET, a: [] }));
		await arrived(socket, frames, received => received.some(isAnswer(9000)));
		expect(host.router.isDeviceVisible(deviceId)).toBe(options.visible);
	}
	return { cookie, deviceId, subscription, socket, frames };
}

function openTab(tabId: string, title = "Refactor parser"): FakeOmp {
	pool.acquire("/work", fakeWindow(10 + omps.length), tabId);
	const omp = omps.at(-1);
	if (!omp) throw new Error("no omp");
	omp.emitStatus("ready");
	omp.emit("sessionInfoUpdate", { type: "session_info_update", title });
	return omp;
}

// Only the trusted fixture puts its loopback service in the store. A real HTTP subscription
// still goes through the public edge's https endpoint check.
async function routeToLocalService(deviceId: string) {
	const push = host.devices.get(deviceId)?.push;
	if (!push?.subscription) throw new Error("missing subscription");
	const port = (pushService.address() as AddressInfo).port;
	const browser = createECDH("prime256v1");
	browser.generateKeys();
	const auth = randomBytes(16);
	host.devices.setPush(deviceId, {
		...push,
		subscription: {
			endpoint: `http://127.0.0.1:${port}/${deviceId}`,
			keys: { p256dh: browser.getPublicKey().toString("base64url"), auth: auth.toString("base64url") },
		},
	});
	await host.devices.flush();
	const ece = createRequire(import.meta.url)("http_ece") as {
		decrypt(body: Buffer, options: { version: string; privateKey: typeof browser; authSecret: Buffer }): Buffer;
	};
	return (body: Buffer) =>
		JSON.parse(ece.decrypt(body, { version: "aes128gcm", privateKey: browser, authSecret: auth }).toString());
}

describe("native notification delivery", () => {
	beforeEach(() => startHost(false));

	it("delivers the first ask and the timed summary to the subscribed phone through the core", async () => {
		const p = await phone({ visible: false });
		const decrypt = await routeToLocalService(p.deviceId);
		const delivered = Promise.withResolvers<void>();
		beforePushReply = async () => delivered.resolve();
		const omp = openTab("tab-a", "Migration");
		omp.ask("ask-1", "Apply changes?");
		await delivered.promise;
		expect(received).toHaveLength(1);
		const [request] = received;
		expect(request).toMatchObject({ path: `/${p.deviceId}`, ttl: "21600", urgency: "high" });
		expect(decrypt(request!.body)).toEqual({
			v: 1,
			kind: "ask",
			title: "Migration",
			body: "Apply changes?",
			tabId: "tab-a",
			tag: "tab:tab-a",
			badge: 1,
		});
		const summary = Promise.withResolvers<void>();
		beforePushReply = async () => summary.resolve();
		openTab("tab-b", "Review").ask("ask-2", "Approve?");
		await advance(3999);
		expect(received).toHaveLength(1);
		await advance(1);
		await summary.promise;
		expect(received).toHaveLength(2);
		expect(decrypt(received[1]!.body)).toEqual({
			v: 1,
			kind: "batch",
			title: "2 need you",
			body: "Review, Migration",
			tag: "tab:tab-a",
			silent: true,
			badge: 2,
		});
	});
});

describe("a tab completing", () => {
	beforeEach(() => startHost());

	it("pushes one payload to a paired device whose socket is hidden, with the tab's title and reply", async () => {
		const p = await phone({ visible: false });
		const omp = openTab("tab-a");
		omp.startTurn();
		omp.endTurn("Fixed the parser and added two tests.");
		expect(calls).toEqual([]);
		await advance(COMPLETION_DEBOUNCE_MS);
		await flush();
		expect(calls).toEqual([
			{
				endpoint: p.subscription.endpoint,
				payload: {
					v: 1,
					kind: "completion",
					title: "Refactor parser",
					body: "Fixed the parser and added two tests.",
					tabId: "tab-a",
					tag: "tab:tab-a",
					badge: 0,
				},
				ttl: 3600,
				urgency: "normal",
			},
		]);
		// A later quiet period sends nothing more.
		await advance(60_000);
		await flush();
		expect(calls).toHaveLength(1);
	});

	it("pushes nothing while the device's socket is visible: the page shows its own toast", async () => {
		await phone({ visible: true });
		const omp = openTab("tab-a");
		omp.startTurn();
		omp.endTurn("Done.");
		await advance(COMPLETION_DEBOUNCE_MS);
		omp.ask("ask-1", "Proceed?");
		await advance(10_000);
		await flush();
		expect(calls).toEqual([]);
	});

	it("pushes to a device with no socket at all: nothing keeps it from the notification", async () => {
		await phone({ visible: false, connect: false });
		const omp = openTab("tab-a");
		omp.startTurn();
		omp.endTurn("One.");
		await advance(COMPLETION_DEBOUNCE_MS);
		await flush();
		expect(calls).toHaveLength(1);
	});

	it("honours the device's categories and hide-content setting", async () => {
		const quiet = await phone({ visible: false, push: { categories: ["ask"] } });
		const hidden = await phone({ visible: false, push: { hideContent: true } });
		const omp = openTab("tab-a", "Secret migration");
		omp.startTurn();
		omp.endTurn("Dropped the production table.");
		await advance(COMPLETION_DEBOUNCE_MS);
		await flush();
		expect(calls.map(call => call.endpoint)).toEqual([hidden.subscription.endpoint]);
		expect(calls[0]?.payload).toEqual({
			v: 1,
			kind: "completion",
			title: "A task finished",
			body: "",
			tabId: "tab-a",
			tag: "tab:tab-a",
			badge: 0,
		});
		expect(JSON.stringify(calls)).not.toMatch(/Secret|production/);
		expect(quiet.deviceId).not.toBe(hidden.deviceId);
	});

	it("stays quiet when the tab starts a new turn within the debounce", async () => {
		await phone({ visible: false });
		const omp = openTab("tab-a");
		omp.startTurn();
		omp.endTurn("First.");
		await advance(COMPLETION_DEBOUNCE_MS - 100);
		omp.startTurn();
		await advance(10_000);
		await flush();
		expect(calls).toEqual([]);
	});

	it("reads in the host's UI language", async () => {
		language.current = "ko";
		await phone({ visible: false, push: { hideContent: true } });
		const omp = openTab("tab-a");
		omp.startTurn();
		omp.endTurn("Done.", "error");
		await advance(COMPLETION_DEBOUNCE_MS);
		await flush();
		expect(calls[0]?.payload).toMatchObject({ kind: "error", title: "작업이 오류로 중단됐어요", body: "" });
	});
});

describe("asks", () => {
	beforeEach(() => startHost());

	it("pushes an ask at once and retracts it with a silent clear when it is answered", async () => {
		const p = await phone({ visible: false });
		const omp = openTab("tab-a");
		omp.ask("ask-1", "Run the migration?");
		await flush();
		expect(calls).toEqual([
			{
				endpoint: p.subscription.endpoint,
				payload: {
					v: 1,
					kind: "ask",
					title: "Refactor parser",
					body: "Run the migration?",
					tabId: "tab-a",
					tag: "tab:tab-a",
					badge: 1,
				},
				ttl: 6 * 60 * 60,
				urgency: "high",
			},
		]);
		await advance(10_000);
		await pool.routeSideChannel("ask-1", { type: "extension_ui_response", id: "ask-1", confirmed: true });
		await flush();
		expect(calls.at(-1)).toMatchObject({
			endpoint: p.subscription.endpoint,
			payload: { v: 1, kind: "clear", tabId: "tab-a", tag: "tab:tab-a", silent: true, badge: 0 },
		});
		expect(calls).toHaveLength(2);
	});
});

describe("subscription lifecycle", () => {
	beforeEach(() => startHost());

	it("prunes a subscription the push service answers 410 to; /api/push then reports unsubscribed", async () => {
		const p = await phone({ visible: false });
		const omp = openTab("tab-a");
		pushStatus = 410;
		omp.ask("ask-1", "Go?");
		await flush();
		expect(calls).toHaveLength(1);
		const state = (await (
			await fetch(`http://127.0.0.1:${port}/${SECRET}/api/push`, { headers: { cookie: p.cookie, ...IDENTITY } })
		).json()) as WebPushStateResponse;
		expect(state.subscribed).toBe(false);
		omp.ask("ask-2", "Again?");
		await flush();
		expect(calls).toHaveLength(1);
	});

	it("stops pushing to a device the moment it is revoked, and its subscription leaves the file", async () => {
		const p = await phone({ visible: false });
		const omp = openTab("tab-a");
		omp.ask("ask-1", "Go?");
		await flush();
		expect(calls).toHaveLength(1);
		host.devices.revoke(p.deviceId);
		omp.ask("ask-2", "Again?");
		omp.startTurn();
		omp.endTurn("Done.");
		await advance(10_000);
		await flush();
		expect(calls).toHaveLength(1);
		expect(host.devices.get(p.deviceId)).toBeUndefined();
	});

	it("pushes nothing while Mobile web is off", async () => {
		await phone({ visible: false });
		const omp = openTab("tab-a");
		await host.stop();
		omp.ask("ask-1", "Go?");
		omp.startTurn();
		omp.endTurn("Done.");
		await advance(10_000);
		await flush();
		expect(calls).toEqual([]);
	});

	it("announces push in hello", async () => {
		const p = await phone({ visible: true });
		if (!p.socket) throw new Error("not connected");
		await arrived(p.socket, p.frames, received => received.length > 0);
		expect(p.frames[0]).toMatchObject({ t: "hello", features: { push: true } });
	});
});

async function invokeNative(params: Parameters<IpcShell["call"]>[0]) {
	const { result } = await core().call<{ value: string }>("ipc.call", params);
	return result.value;
}

describe("the test push from Settings", () => {
	beforeEach(() => startHost());

	function testPush(deviceId: string | null, ...args: unknown[]) {
		return invokeNative({
			caller: { key: deviceId ? "c1" : "w1", window: deviceId ? -1 : 1, connId: deviceId ? "1" : null, deviceId },
			channel: "web-push:test",
			dir: "invoke",
			args,
		});
	}

	it("goes to the device's own subscription whatever its categories, even with its page in the foreground", async () => {
		const quiet = await phone({ visible: true, push: { categories: ["ask"] } });
		const other = await phone({ visible: false });
		const decrypt = await routeToLocalService(quiet.deviceId);
		await routeToLocalService(other.deviceId);
		await core().call("prefs.update", { file: join(userData, "prefs.json"), key: "language", value: "ko" });
		if (!quiet.socket) throw new Error("phone not connected");
		quiet.socket.send(JSON.stringify({ t: "inv", id: 9010, ch: "web-push:test", a: [other.deviceId] }));
		await arrived(quiet.socket, quiet.frames, frames => frames.some(isAnswer(9010)));
		expect(quiet.frames.find(isAnswer(9010))).toMatchObject({ ok: true, v: "sent" });
		expect(received).toHaveLength(1);
		expect(received[0]).toMatchObject({ path: `/${quiet.deviceId}`, ttl: "60", urgency: "normal" });
		expect(decrypt(received[0]!.body)).toEqual({
			v: 1,
			kind: "completion",
			title: "Momo",
			body: "테스트 알림",
			tag: "test",
		});
	});

	it("answers none for desktop, unknown and unsubscribed callers", async () => {
		const p = await phone({ visible: false });
		expect(await testPush(null, p.deviceId)).toBe("none");
		expect(await testPush("no-such-device", p.deviceId)).toBe("none");
		const removed = await post("/api/push", { subscription: null }, { cookie: p.cookie });
		expect(removed.status).toBe(200);
		expect(await testPush(p.deviceId)).toBe("none");
		expect(received).toEqual([]);
	});

	it("keeps a subscription renewed while the test push is in flight", async () => {
		const p = await phone({ visible: false, connect: false });
		await routeToLocalService(p.deviceId);
		pushStatus = 410;
		const started = Promise.withResolvers<void>();
		const reply = Promise.withResolvers<void>();
		beforePushReply = () => {
			started.resolve();
			return reply.promise;
		};
		const send = testPush(p.deviceId);
		try {
			await started.promise;
			const renewed = await post("/api/push", { subscription: p.subscription }, { cookie: p.cookie });
			expect(renewed.status).toBe(200);
		} finally {
			reply.resolve();
		}
		expect(await send).toBe("gone");
		await host.devices.flush();
		expect(host.devices.get(p.deviceId)?.push?.subscription).toEqual(p.subscription);
	});

	it("forgets a subscription the push service answers 410 to", async () => {
		const p = await phone({ visible: false, connect: false });
		pushStatus = 410;
		await routeToLocalService(p.deviceId);
		expect(await testPush(p.deviceId)).toBe("gone");
		await flush();
		const state = (await (
			await fetch(`http://127.0.0.1:${port}/${SECRET}/api/push`, { headers: { cookie: p.cookie, ...IDENTITY } })
		).json()) as WebPushStateResponse;
		expect(state.subscribed).toBe(false);
	});
});
