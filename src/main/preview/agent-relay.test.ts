/**
 * The preview's relay "extension" carries the core's decisions (services browsing/relay.rs, whose tests hold the
 * protocol, refusal and session cases) out on a fake per-page debugger, through the real core.
 */
import { EventEmitter } from "node:events";
import { describe, expect, it, vi } from "vitest";
import { hub } from "../core/hub";
import { PreviewRelayExtension, type RelayDebugger, relayExtensionUrl } from "./agent-relay";

class FakeDebugger extends EventEmitter {
	attached = false;
	rendered = false;
	history: Array<{ id: number; url: string }> = [];
	sent: Array<{ method: string; params?: object; sessionId?: string }> = [];
	attach(): void {
		if (this.attached) throw new Error("already attached");
		this.attached = true;
	}
	detach(): void {
		this.attached = false;
		this.emit("detach", {}, "target closed");
	}
	isAttached(): boolean {
		return this.attached;
	}
	async sendCommand(method: string, params?: object, sessionId?: string): Promise<unknown> {
		this.sent.push({ method, params, sessionId });
		if (method === "Page.getNavigationHistory") {
			return { currentIndex: this.history.length - 1, entries: this.history };
		}
		return method === "Runtime.evaluate" ? { result: { type: "string", value: "Example" } } : undefined;
	}
}

function setup(options: { persistentProfile?: boolean } = {}) {
	const fake = new FakeDebugger();
	const posted: Array<Record<string, unknown>> = [];
	const activity: string[] = [];
	const extension = new PreviewRelayExtension(
		{
			id: 7,
			url: () => "https://example.com/",
			title: () => "Example",
			userAgent: () => "Mozilla/5.0 Chrome/138.0.7204.0 Electron/36.9.5",
			// The fake implements the slice the relay uses; Electron's overloads are not reproducible here.
			debugger: fake as unknown as RelayDebugger,
			ensureRenderer: async () => {
				fake.rendered = true;
			},
		},
		message => posted.push(message as Record<string, unknown>),
		method => {
			activity.push(method);
		},
		options,
	);
	const rpc = async (id: number, body: Record<string, unknown>) => {
		extension.handle(JSON.stringify({ t: "rpc", id, ...body }));
		const { promise, resolve } = Promise.withResolvers<void>();
		setImmediate(resolve);
		await promise;
		return posted.find(message => message.t === "rpcResult" && message.id === id);
	};
	return { fake, posted, activity, extension, rpc };
}

describe("preview relay extension", () => {
	it("says hello with the one preview tab in stock's discarded-tabs protocol", () => {
		const { extension, posted } = setup();
		expect(extension.hello("momo-preview-x")).toEqual({
			t: "hello",
			instanceId: "momo-preview-x",
			userAgent: "Mozilla/5.0 Chrome/138.0.7204.0 Electron/36.9.5",
			browserVersion: "Chrome/138.0.7204.0",
			discardedTabsProtocol: 1,
			tabs: [
				{
					tabId: 7,
					url: "https://example.com/",
					title: "Example",
					active: true,
					discarded: false,
					windowId: 1,
					pinned: false,
					groupId: -1,
				},
			],
			attachedTabIds: [],
		});
		extension.pageUpdated();
		expect(posted.at(-1)).toMatchObject({ t: "tabUpdated", tab: { tabId: 7, url: "https://example.com/" } });
	});

	it("attaches, forwards commands and events with session ids, and reports activity", async () => {
		const { fake, posted, activity, rpc } = setup();
		expect(await rpc(1, { op: "attach", tabId: 7 })).toEqual({ t: "rpcResult", id: 1, ok: true, result: {} });
		expect(fake.attached).toBe(true);
		expect(fake.rendered).toBe(true);
		expect(
			await rpc(2, { op: "send", tabId: 7, method: "Runtime.evaluate", params: { expression: "document.title" } }),
		).toEqual({ t: "rpcResult", id: 2, ok: true, result: { result: { type: "string", value: "Example" } } });
		// Not announced yet: refused before the debugger sees it.
		expect((await rpc(3, { op: "send", tabId: 7, sessionId: "child-1", method: "Runtime.enable" }))?.ok).toBe(false);
		fake.emit("message", {}, "Target.attachedToTarget", {
			sessionId: "child-1",
			targetInfo: { type: "iframe", targetId: "frame-1" },
			waitingForDebugger: false,
		});
		expect((await rpc(4, { op: "send", tabId: 7, sessionId: "child-1", method: "Runtime.enable" }))?.ok).toBe(true);
		expect(fake.sent.map(entry => [entry.method, entry.sessionId])).toEqual([
			["Runtime.evaluate", undefined],
			["Runtime.enable", "child-1"],
		]);
		fake.emit("message", {}, "Page.loadEventFired", { timestamp: 1 }, "child-1");
		expect(posted.at(-1)).toEqual({
			t: "cdpEvent",
			tabId: 7,
			sessionId: "child-1",
			method: "Page.loadEventFired",
			params: { timestamp: 1 },
		});
		expect(activity).toEqual(["attach", "Runtime.evaluate", "Runtime.enable"]);
		// Announced sessions end with the debugger attachment.
		await rpc(5, { op: "detach", tabId: 7 });
		await rpc(6, { op: "attach", tabId: 7 });
		expect((await rpc(7, { op: "send", tabId: 7, sessionId: "child-1", method: "Runtime.enable" }))?.ok).toBe(false);
	});

	it("answers refusals without the debugger and ignores frames that are no RPC", async () => {
		const { fake, posted, extension, rpc } = setup();
		await rpc(1, { op: "attach", tabId: 7 });
		for (const [id, body] of [
			[2, { op: "send", tabId: 7, method: "Page.navigate", params: { url: "file:///etc/passwd" } }],
			[3, { op: "send", tabId: 7, method: "Target.attachToTarget", params: {} }],
			[4, { op: "createTab", url: "https://example.org/" }],
			[5, { op: "send", tabId: 99, method: "Runtime.enable" }],
		] as const) {
			expect((await rpc(id, body))?.ok).toBe(false);
		}
		expect(fake.sent).toEqual([]);
		expect((await rpc(6, { op: "group", tabIds: [7], title: "omp", color: "cyan" }))?.result).toEqual({
			grouped: {},
		});
		const before = posted.length;
		extension.handle("not json");
		extension.handle(JSON.stringify({ t: "pong" }));
		expect(posted).toHaveLength(before);
	});

	it("reads the history entry's URL before going back or forward", async () => {
		const { fake, rpc } = setup();
		await rpc(1, { op: "attach", tabId: 7 });
		fake.history = [
			{ id: 1, url: "https://a.test/" },
			{ id: 2, url: "file:///etc/passwd" },
		];
		const go = (id: number, entryId: unknown) =>
			rpc(id, { op: "send", tabId: 7, method: "Page.navigateToHistoryEntry", params: { entryId } });
		expect((await go(2, 1))?.ok).toBe(true);
		expect((await go(3, 2))?.ok).toBe(false);
		expect(fake.sent.map(entry => entry.method)).toEqual([
			"Page.getNavigationHistory",
			"Page.navigateToHistoryEntry",
			"Page.getNavigationHistory",
		]);
	});

	it("marks a relay-requested detach and releases the debugger on dispose", async () => {
		const { fake, posted, activity, extension, rpc } = setup();
		await rpc(1, { op: "attach", tabId: 7 });
		await rpc(2, { op: "detach", tabId: 7 });
		expect(posted.find(message => message.t === "detached")).toEqual({
			t: "detached",
			tabId: 7,
			reason: "target closed",
			relayInitiated: true,
		});
		expect(activity.at(-1)).toBe("");
		await rpc(3, { op: "attach", tabId: 7 });
		extension.dispose();
		expect(fake.attached).toBe(false);
		expect(fake.listenerCount("message")).toBe(0);
		expect((await rpc(4, { op: "attach", tabId: 7 }))?.ok).toBe(false);
	});

	it("never forwards a persistent profile's cookies, and forwards an ephemeral page's untouched", () => {
		const persistent = setup({ persistentProfile: true });
		const ephemeral = setup();
		const params = {
			requestId: "1",
			request: { url: "https://a.test/", headers: { Cookie: "sid=s", Accept: "*/*" } },
		};
		for (const { fake } of [persistent, ephemeral]) {
			fake.emit("message", {}, "Network.requestWillBeSentExtraInfo", { requestId: "1", associatedCookies: [] });
			fake.emit("message", {}, "Network.requestWillBeSent", params);
		}
		expect(persistent.posted).toEqual([
			{
				t: "cdpEvent",
				tabId: 7,
				method: "Network.requestWillBeSent",
				params: { requestId: "1", request: { url: "https://a.test/", headers: { Accept: "*/*" } } },
			},
		]);
		expect(ephemeral.posted.map(message => message.method)).toEqual([
			"Network.requestWillBeSentExtraInfo",
			"Network.requestWillBeSent",
		]);
		expect(ephemeral.posted.at(-1)?.params).toEqual(params);
	});

	it("accepts only stock's loopback relay endpoint", () => {
		const token = "abcdefghijklmnopqrstuvwxyz012345";
		expect(relayExtensionUrl("http://127.0.0.1:9333", token)).toBe(`ws://127.0.0.1:9333/ext?token=${token}`);
		expect(relayExtensionUrl("http://localhost:9333", token)).toBeNull();
		expect(relayExtensionUrl("http://127.0.0.1:9333", "short")).toBeNull();
	});

	it("forwards nothing and dials nowhere when the core cannot answer", () => {
		const { fake, posted } = setup();
		const call = vi.spyOn(hub(), "callOnce").mockImplementation(() => {
			throw new Error("hub unavailable");
		});
		try {
			fake.emit("message", {}, "Page.loadEventFired", { timestamp: 1 });
			expect(posted).toEqual([]);
			expect(relayExtensionUrl("http://127.0.0.1:9333", "abcdefghijklmnopqrstuvwxyz012345")).toBeNull();
		} finally {
			call.mockRestore();
		}
	});
});
