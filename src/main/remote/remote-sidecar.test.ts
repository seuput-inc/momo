import { createHash } from "node:crypto";
import { mkdtemp, rm } from "node:fs/promises";
import { type AddressInfo, createServer as createNetServer } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { codedError, ipcErrorCode } from "../../shared/ipc-error-codes";
import type { RemoteLinkState } from "../../shared/ipc-types";
import { nativeCliResume } from "../../shared/native-session";
import type { RpcResponse, SidecarStatusPayload } from "../../shared/rpc-types";
import type { BridgeConnectResult } from "../bridge-health";
import { VIEW_ENDED_EVENT } from "../sidecar-types";
import { MAX_OPEN_TITLE_CHARS, SIGN_IN_CALLBACK_METHOD, TabEventMessage, type TabStatusArg } from "./app-protocol";
import { ImageBlobCache } from "./image-blob-cache";
import { createReadEncoder } from "./link-events";
import { PendingTabCloses, type RemoteLink, RemoteSidecar, type RemoteSidecarOptions } from "./remote-sidecar";

interface SentRequest {
	method: string;
	params: Record<string, unknown>;
	timeoutMs: number | undefined;
}

/** A RemoteClient stand-in: records requests, answers from per-method handlers, refuses while not online. */
class FakeLink implements RemoteLink {
	readonly deviceId = "host-b";
	state: RemoteLinkState = "online";
	readonly sent: SentRequest[] = [];
	attached = false;
	readonly handlers: Record<string, (params: Record<string, unknown>) => unknown> = {
		"tab.open": params => ({ cwd: `/canonical${String(params.cwd)}`, kind: "agent", attached: this.attached }),
		"tab.command": (): RpcResponse => ({ type: "response", command: "get_state", success: true, data: { ok: 1 } }),
	};

	async request<T>(method: string, params: unknown, timeoutMs?: number): Promise<T> {
		if (this.state !== "online") throw Object.assign(new Error("host-b is offline"), { code: "remote_offline" });
		const record = params as Record<string, unknown>;
		this.sent.push({ method, params: record, timeoutMs });
		return (this.handlers[method]?.(record) ?? null) as T;
	}

	/** The requests sent, without the `tab.shown` notice every open is followed by. */
	methods(): string[] {
		return this.sent.filter(request => request.method !== "tab.shown").map(request => request.method);
	}
}

function hostStatus(status: TabStatusArg["status"], extra: Partial<TabStatusArg> = {}): TabEventMessage {
	return {
		rtab: "tab-1",
		name: "status",
		arg: {
			status,
			statusPayload: {},
			processAlive: status === "ready",
			cwd: "/canonical/p",
			kind: "agent",
			...extra,
		},
	};
}

function setup(
	options: {
		listsRef?: (ref: string) => boolean;
		keepOnHost?: () => boolean;
		cwd?: string;
		signInRelay?: RemoteSidecarOptions["signInRelay"];
		imageBlobs?: ImageBlobCache;
		backend?: RemoteSidecarOptions["backend"];
		resumeHandle?: unknown;
		sessionTitle?: RemoteSidecarOptions["sessionTitle"];
	} = {},
): {
	link: FakeLink;
	sidecar: RemoteSidecar;
	statuses: SidecarStatusPayload[];
	disposed: number[];
	deferredCloses: string[];
	steps: string[];
} {
	const link = new FakeLink();
	const disposed: number[] = [];
	const deferredCloses: string[] = [];
	const steps: string[] = [];
	const sidecar = new RemoteSidecar({
		link,
		rtab: "tab-1",
		cwd: "/p",
		kind: "agent",
		fresh: true,
		offlineMessage: () => "Device offline",
		unansweredMessage: () => "Host B has not answered yet",
		...options,
		log: (step, details) => steps.push(details.step === undefined ? step : `${step} ${String(details.step)}`),
		onDispose: () => disposed.push(1),
		deferClose: rtab => deferredCloses.push(rtab),
	});
	const statuses: SidecarStatusPayload[] = [];
	sidecar.on("status", (payload: SidecarStatusPayload) => statuses.push(payload));
	return { link, sidecar, statuses, disposed, deferredCloses, steps };
}

async function settle(): Promise<void> {
	for (let i = 0; i < 5; i++) await Promise.resolve();
}

/** A Direct API conversation's real id (`get_state.sessionFile`): `direct:` and a UUID. */
const DIRECT_ID = "direct:3f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13";

describe("RemoteSidecar", () => {
	it("follows the host's resume handle, so a renamed or ⌘N'd conversation reopens with the latest one", async () => {
		const backend = { kind: "direct_api", provider: "anthropic" } as const;
		const handle = (nativeId: string, title: string) => ({
			backend,
			nativeId,
			cwd: "/p",
			metadata: { sessionTitle: title, sessionTitleSource: "user" },
		});
		const { link, sidecar } = setup({ backend, resumeHandle: handle(DIRECT_ID, "A") });
		const reported: unknown[] = [];
		sidecar.on("resumeHandle", (h: unknown) => reported.push(h));
		// The tab runs on the host; each re-open after a lost link sends what it reopens by now.
		sidecar.restart(undefined, DIRECT_ID);
		await settle();
		const reopenParams = async () => {
			link.sent.length = 0;
			link.state = "offline";
			sidecar.linkStateChanged("offline");
			link.state = "online";
			sidecar.linkStateChanged("online");
			await settle();
			return link.sent.find(request => request.method === "tab.open")?.params;
		};

		// Renamed A → B on the host: the pool hears B (its closed-tab entry), and a re-open sends B, never A.
		sidecar.handleEvent({ rtab: "tab-1", name: "resumeHandle", arg: handle(DIRECT_ID, "B") });
		expect(reported).toEqual([handle(DIRECT_ID, "B")]);
		expect(await reopenParams()).toMatchObject({ sessionPath: DIRECT_ID, resumeHandle: handle(DIRECT_ID, "B") });

		// ⌘N clears the handle: the old id is no conversation to reopen by any more.
		sidecar.handleEvent({ rtab: "tab-1", name: "resumeHandle", arg: null });
		expect(reported.at(-1)).toBeNull();
		const cleared = await reopenParams();
		expect(cleared).toBeDefined();
		expect(cleared).not.toHaveProperty("resumeHandle");
		expect(cleared).not.toHaveProperty("backend");

		// The new conversation's first id: reopened by it.
		const next = "direct:0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
		sidecar.handleEvent({ rtab: "tab-1", name: "resumeHandle", arg: handle(next, "C") });
		sidecar.handleEvent({ rtab: "tab-1", name: "session", arg: { sessionId: next, sessionFile: next } });
		expect(await reopenParams()).toMatchObject({ sessionPath: next, backend, resumeHandle: handle(next, "C") });

		// Something that is no handle changes nothing.
		sidecar.handleEvent({ rtab: "tab-1", name: "resumeHandle", arg: { nativeId: 7 } });
		expect(await reopenParams()).toMatchObject({ resumeHandle: handle(next, "C") });
	});

	it("learns a fresh Direct API tab's backend from its first handle, so its closed entry reopens by both", async () => {
		const backend = { kind: "direct_api", provider: "anthropic" } as const;
		const resumeHandle = { backend, nativeId: DIRECT_ID, cwd: "/p", metadata: {} };
		const { sidecar } = setup();
		expect(sidecar.backend).toBeUndefined();
		const resolved: unknown[] = [];
		const order: string[] = [];
		sidecar.on("backendResolved", (b: unknown) => {
			resolved.push(b);
			order.push("backend");
		});
		sidecar.on("resumeHandle", () => order.push("handle"));
		sidecar.start();
		await settle();
		sidecar.handleEvent({ rtab: "tab-1", name: "resumeHandle", arg: resumeHandle });
		// The pool records the backend before the handle: the closed-tab entry has both.
		expect(resolved).toEqual([backend]);
		expect(order).toEqual(["backend", "handle"]);
		expect(sidecar.backend).toEqual(backend);
		// The same backend again is nothing new.
		sidecar.handleEvent({ rtab: "tab-1", name: "resumeHandle", arg: { ...resumeHandle, metadata: { x: 1 } } });
		expect(resolved).toHaveLength(1);

		// Closed, then reopened from that entry: the host's check (`nativeCliResume`) passes on what it recorded.
		const saved = { backend: sidecar.backend, resumeHandle };
		expect(nativeCliResume(saved.backend, saved.resumeHandle, DIRECT_ID)).toMatchObject({
			backend,
			nativeId: DIRECT_ID,
		});
		const reopened = setup(saved);
		reopened.sidecar.restart(undefined, DIRECT_ID);
		await settle();
		expect(reopened.link.sent[0]).toMatchObject({
			method: "tab.open",
			params: { sessionPath: DIRECT_ID, backend, resumeHandle },
		});
	});

	it("hands the host the name a tab of another backend was given before its first message, as the host renames it", async () => {
		const { link, sidecar } = setup({ sessionTitle: { text: "내 결제 작업", source: "user" } });
		sidecar.start();
		await settle();
		expect(link.sent[0]).toMatchObject({
			method: "tab.open",
			params: { sessionTitle: "내 결제 작업", sessionTitleSource: "user" },
		});
		const reopen = async () => {
			link.sent.length = 0;
			link.state = "offline";
			sidecar.linkStateChanged("offline");
			link.state = "online";
			sidecar.linkStateChanged("online");
			await settle();
			return link.sent.find(request => request.method === "tab.open")?.params;
		};
		sidecar.handleEvent({
			rtab: "tab-1",
			name: "sessionInfoUpdate",
			arg: { type: "session_info_update", title: "결제 재시도", titleSource: "auto" },
		});
		expect(await reopen()).toMatchObject({ sessionTitle: "결제 재시도", sessionTitleSource: "auto" });
		// Cleared on the host (⌘N): nothing to hand over.
		sidecar.handleEvent({
			rtab: "tab-1",
			name: "sessionInfoUpdate",
			arg: { type: "session_info_update", title: "", titleSource: null },
		});
		const cleared = await reopen();
		expect(cleared).not.toHaveProperty("sessionTitle");
		expect(cleared).not.toHaveProperty("sessionTitleSource");
		// A source the host would refuse is never sent.
		const odd = setup({ sessionTitle: { text: "x", source: "bogus" } });
		odd.sidecar.start();
		await settle();
		expect(odd.link.sent[0]?.params).not.toHaveProperty("sessionTitle");
	});

	it("cuts a title longer than the host's tab.open takes, so a reconnect still reopens the tab", async () => {
		const { link, sidecar } = setup({ sessionTitle: { text: "짧은 제목", source: "user" } });
		sidecar.start();
		await settle();
		// 499 + 2 (an emoji's surrogate pair) + 10 UTF-16 units: the cut never splits the emoji.
		const long = `${"가".repeat(499)}😀${"끝".repeat(10)}`;
		sidecar.handleEvent({
			rtab: "tab-1",
			name: "sessionInfoUpdate",
			arg: { type: "session_info_update", title: long, titleSource: "user" },
		});
		link.sent.length = 0;
		link.state = "offline";
		sidecar.linkStateChanged("offline");
		link.state = "online";
		sidecar.linkStateChanged("online");
		await settle();
		const reopened = link.sent.find(request => request.method === "tab.open")?.params as { sessionTitle?: string };
		expect(reopened.sessionTitle).toBe("가".repeat(499));
		expect(reopened.sessionTitle?.length).toBeLessThanOrEqual(MAX_OPEN_TITLE_CHARS);
	});

	it("reopens a closed CLI or direct API conversation on the host with its backend and the handle that names it", async () => {
		const backend = { kind: "direct_api", provider: "anthropic" } as const;
		const resumeHandle = {
			backend,
			nativeId: DIRECT_ID,
			cwd: "/p",
			metadata: { sessionTitle: "CSV 내보내기 필터", sessionTitleSource: "user" },
		};
		const reopened = setup({ backend, resumeHandle });
		// The pool starts a restored tab by restarting it on its session.
		reopened.sidecar.restart(undefined, DIRECT_ID);
		await settle();
		expect(reopened.link.sent[0]).toMatchObject({
			method: "tab.open",
			params: { rtab: "tab-1", sessionPath: DIRECT_ID, backend, resumeHandle },
		});
		// Another session on the same tab is a stock file there: the handle is not its.
		const other = setup({ backend, resumeHandle });
		other.sidecar.restart(undefined, "/s/next.jsonl");
		await settle();
		expect(other.link.sent[0]?.params).toEqual({
			rtab: "tab-1",
			cwd: "/p",
			kind: "agent",
			fresh: true,
			sessionPath: "/s/next.jsonl",
		});
		const listed = setup({ listsRef: ref => ref === "/s/next.jsonl" });
		listed.sidecar.restart(undefined, "/s/next.jsonl");
		await settle();
		expect(listed.link.sent[0]?.params).toMatchObject({ ownerDeviceId: "host-b", sessionRef: "/s/next.jsonl" });
	});

	it("opens and starts the tab on the host, then re-emits the host's events verbatim", async () => {
		const { link, sidecar, statuses } = setup();
		expect(sidecar.status).toBe("asleep");
		expect(sidecar.rpcClient).toBeNull();
		expect(sidecar.device).toBe("host-b");

		sidecar.start();
		expect(sidecar.status).toBe("starting");
		await settle();
		expect(link.methods()).toEqual(["tab.open", "tab.start"]);
		expect(link.sent[0]?.params).toEqual({ rtab: "tab-1", cwd: "/p", kind: "agent", fresh: true });
		// The host's canonical cwd wins.
		expect(sidecar.cwd).toBe("/canonical/p");

		sidecar.handleEvent(hostStatus("ready", { statusPayload: { modelFallback: "x/y" } }));
		expect(sidecar.status).toBe("ready");
		expect(sidecar.processAlive).toBe(true);
		expect(statuses.at(-1)).toEqual({ status: "ready", cwd: "/canonical/p", modelFallback: "x/y" });

		const events: unknown[] = [];
		sidecar.on("events", (batch: unknown) => events.push(batch));
		sidecar.on("extensionUi", (request: unknown) => events.push(request));
		sidecar.on("hostToolCall", (request: unknown) => events.push(request));
		const batch = [{ type: "agent_start" }];
		sidecar.handleEvent({ rtab: "tab-1", name: "events", arg: batch });
		sidecar.handleEvent({ rtab: "tab-1", name: "extensionUi", arg: { id: "ui-1", method: "confirm" } });
		sidecar.handleEvent({ rtab: "tab-1", name: "hostToolCall", arg: { id: "ht-1", toolName: "gui_notify" } });
		expect(events).toEqual([batch, { id: "ui-1", method: "confirm" }, { id: "ht-1", toolName: "gui_notify" }]);
		const wait = { requestId: "row", step: "prepare", wait: { reason: "slots" } };
		const waits: unknown[] = [];
		sidecar.on("worktreeWait", event => waits.push(event));
		sidecar.handleEvent({ rtab: "tab-1", name: "worktreeWait", arg: wait });
		sidecar.handleEvent({ rtab: "tab-1", name: "worktreeWait", arg: { ...wait, wait: "raw stderr" } });
		expect(waits).toEqual([wait]);

		const bridges: BridgeConnectResult[] = [];
		sidecar.on("bridge", (result: BridgeConnectResult) => bridges.push(result));
		sidecar.handleEvent({
			rtab: "tab-1",
			name: "bridge",
			arg: { connected: true, ompVersion: "19.0.0", unavailable: [{ feature: "mcp" }] },
		});
		const bridge = bridges[0];
		if (!bridge?.connected) throw new Error("expected a connected bridge result");
		// The capabilities probe is answered from what the host already learned.
		expect(await bridge.bridge.request("capabilities")).toEqual({
			ompVersion: "19.0.0",
			unavailable: [{ feature: "mcp" }],
		});
	});

	// The owner's rule (9 Nov 2026): no time limit ends or fails a start. The tab shows what the host says (queued,
	// starting, slow) for as long as it takes; only the host's own failure is an error.
	describe("a start that takes long waits with the host, never an error", () => {
		afterEach(() => {
			vi.useRealTimers();
		});

		it("shows the host's queued start for as long as it waits, then its start and ready", async () => {
			vi.useFakeTimers();
			const { sidecar, steps } = setup();
			sidecar.start();
			await settle();
			// The host's start queue holds the tab behind other starts (a relaunch with many tabs).
			sidecar.handleEvent(hostStatus("starting", { statusPayload: { queued: true } }));
			await vi.advanceTimersByTimeAsync(180_000);
			expect(sidecar.statusPayload).toEqual({ status: "starting", cwd: "/canonical/p", queued: true });
			sidecar.handleEvent(hostStatus("starting"));
			sidecar.handleEvent(hostStatus("ready"));
			expect(sidecar.status).toBe("ready");
			expect(steps).toEqual(["open", "start", "ready ready"]);
		});

		it("shows a host's slow omp with what it printed for as long as it takes, never an error", async () => {
			vi.useFakeTimers();
			const { sidecar, steps } = setup();
			sidecar.start();
			await settle();
			sidecar.handleEvent(hostStatus("starting", { statusPayload: { slow: true, message: "loading models" } }));
			await vi.advanceTimersByTimeAsync(180_000);
			expect(sidecar.statusPayload).toEqual({
				status: "starting",
				cwd: "/canonical/p",
				slow: true,
				message: "loading models",
			});
			sidecar.handleEvent(hostStatus("ready"));
			expect(sidecar.status).toBe("ready");
			expect(steps).toEqual(["open", "start", "ready ready"]);
		});

		it("keeps waiting for a host that leaves its open unanswered, says so, and opens again", async () => {
			vi.useFakeTimers();
			const { link, sidecar, steps } = setup();
			// The link gives up on `tab.open` after its own 30 s: a host too busy to answer, not a failed start.
			const answer = link.handlers["tab.open"] as (params: Record<string, unknown>) => unknown;
			link.handlers["tab.open"] = () => {
				link.handlers["tab.open"] = answer;
				return new Promise((_, reject) =>
					setTimeout(
						() => reject(Object.assign(new Error("tab.open timed out after 30000 ms"), { code: "timeout" })),
						30_000,
					),
				);
			};
			sidecar.start();
			await vi.advanceTimersByTimeAsync(30_000);
			expect(sidecar.statusPayload).toMatchObject({
				status: "starting",
				slow: true,
				message: "Host B has not answered yet",
			});
			await settle();
			expect(link.methods()).toEqual(["tab.open", "tab.open", "tab.start"]);
			sidecar.handleEvent(hostStatus("ready"));
			expect(sidecar.status).toBe("ready");
			expect(steps).toContain("unanswered open");
		});

		it("waits on a link that never finishes connecting, then opens once it is up", async () => {
			vi.useFakeTimers();
			const { link, sidecar } = setup();
			link.state = "connecting";
			sidecar.start();
			await vi.advanceTimersByTimeAsync(180_000);
			expect(sidecar.status).toBe("starting");
			link.state = "online";
			sidecar.linkStateChanged("online");
			await settle();
			expect(link.methods()).toEqual(["tab.open", "tab.start"]);
			sidecar.handleEvent(hostStatus("ready"));
			expect(sidecar.status).toBe("ready");
		});
	});

	it("rebuilds a get_autopilot answer sent as a delta, and asks again whole for one it holds no copy of", async () => {
		const { link, sidecar } = setup();
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("ready"));
		const host = createReadEncoder();
		const status = (cycles: number) => ({ active: true, cycles: Array.from({ length: cycles }, (_, n) => ({ n })) });
		let cycles = 3;
		// The host's encoder answered once for a connection this sidecar never read: its next answer is a delta of a
		// copy the sidecar lacks.
		host(status(2), false);
		link.handlers["tab.command"] = params => ({
			type: "response",
			command: "get_autopilot",
			success: true,
			data: JSON.parse(JSON.stringify(host(status(cycles++), params.fresh === true))),
		});
		const read = () => sidecar.rpcClient?.command({ type: "get_autopilot" });
		await expect(read()).resolves.toMatchObject({ data: status(4) });
		expect(
			link.sent.filter(request => request.method === "tab.command").map(request => request.params.fresh),
		).toEqual([undefined, true]);
		await expect(read()).resolves.toMatchObject({ data: status(5) });
		expect(link.sent.filter(request => request.method === "tab.command")).toHaveLength(3);
	});

	it("keeps a chain per read: the command list and the transcript's tail interleave, each rebuilt from its own copy", async () => {
		const { link, sidecar } = setup();
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("ready"));
		const hosts = new Map<string, ReturnType<typeof createReadEncoder>>();
		const commands = (n: number) => ({ commands: Array.from({ length: n }, (_, i) => ({ name: `skill:${i}` })) });
		const page = (n: number) => ({
			messages: Array.from({ length: n }, (_, i) => ({ role: "user", i })),
			totalMessages: n,
		});
		let n = 10;
		link.handlers["tab.command"] = params => {
			const command = params.command as { type: string };
			const key = command.type;
			let encode = hosts.get(key);
			if (!encode) {
				encode = createReadEncoder();
				hosts.set(key, encode);
			}
			const data = key === "get_available_commands" ? commands(n) : page(n);
			return {
				type: "response",
				command: key,
				success: true,
				data: JSON.parse(JSON.stringify(encode(data, params.fresh === true))),
			};
		};
		const list = () => sidecar.rpcClient?.command({ type: "get_available_commands" });
		const tail = () => sidecar.rpcClient?.command({ type: "get_transcript_page", fromEnd: true, limit: 200 });
		await expect(list()).resolves.toMatchObject({ data: commands(10) });
		await expect(tail()).resolves.toMatchObject({ data: page(10) });
		n = 11;
		await expect(list()).resolves.toMatchObject({ data: commands(11) });
		await expect(tail()).resolves.toMatchObject({ data: page(11) });
		expect(
			link.sent.filter(request => request.method === "tab.command").map(request => request.params.fresh),
		).toEqual([undefined, undefined, undefined, undefined]);
	});

	it("reads a page's pictures by reference, once each, and keeps the delta chain on the host's referenced pages", async () => {
		const dir = await mkdtemp(path.join(tmpdir(), "momo-sidecar-pictures-"));
		try {
			const { link, sidecar } = setup({ imageBlobs: new ImageBlobCache(dir) });
			sidecar.start();
			await settle();
			sidecar.handleEvent(hostStatus("ready"));
			const picture = Buffer.from("a generated picture, 4 Nov 2026");
			const ref = `blob:sha256:${createHash("sha256").update(picture).digest("hex")}`;
			const page = (n: number) => ({
				messages: [
					{ role: "toolResult", content: [{ type: "image", data: ref, mimeType: "image/webp" }] },
					...Array.from({ length: n }, (_, i) => ({ role: "user", content: `m${i}` })),
				],
				totalMessages: n + 1,
				version: `v${n}`,
			});
			const encode = createReadEncoder();
			let n = 1;
			let blobReads = 0;
			link.handlers["tab.command"] = params => {
				const command = params.command as { type: string; imageRefs?: boolean; cursor?: string };
				if (command.type === "read_image_blob") {
					blobReads++;
					return {
						type: "response",
						command: command.type,
						success: true,
						data: { data: picture.toString("base64") },
					};
				}
				expect(command.imageRefs).toBe(true);
				const data = command.cursor ? page(0) : encode(page(n), params.fresh === true);
				return { type: "response", command: command.type, success: true, data: JSON.parse(JSON.stringify(data)) };
			};
			const shown = (n: number) => ({
				...page(n),
				messages: page(n).messages.map((message, i) =>
					i === 0
						? {
								...message,
								content: [{ type: "image", data: picture.toString("base64"), mimeType: "image/webp" }],
							}
						: message,
				),
			});
			const tail = () => sidecar.rpcClient?.command({ type: "get_transcript_page", fromEnd: true, limit: 200 });
			await expect(tail()).resolves.toMatchObject({ data: shown(1) });
			n = 2;
			// The delta against the first page applies: the device's copy of it still names the picture by reference.
			await expect(tail()).resolves.toMatchObject({ data: shown(2) });
			await expect(
				sidecar.rpcClient?.command({ type: "get_transcript_page", cursor: "c1", limit: 200 }),
			).resolves.toMatchObject({ data: shown(0) });
			// One read of the picture for three pages; then it is on this device's disk.
			expect(blobReads).toBe(1);
			expect(
				link.sent.filter(request => request.method === "tab.command").map(request => request.params.fresh),
			).toEqual([undefined, undefined, undefined, undefined]);
		} finally {
			await rm(dir, { recursive: true, force: true });
		}
	});

	it("forwards commands, side-channel frames and lifecycle calls to its rtab on the host", async () => {
		const { link, sidecar } = setup();
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("ready"));

		const response = await sidecar.rpcClient?.command({ type: "get_state" }, 20_000);
		expect(response).toMatchObject({ success: true, data: { ok: 1 } });
		const command = link.sent.find(request => request.method === "tab.command");
		expect(command?.params).toEqual({ rtab: "tab-1", command: { type: "get_state" }, timeoutMs: 20_000 });
		// The link waits for the host's own timeout plus the round trip.
		expect(command?.timeoutMs).toBeGreaterThan(20_000);

		// Sent once the open tab is confirmed, so it is awaited before the next calls.
		await sidecar.sendSideChannel({ type: "host_tool_result", id: "ht-1" });
		sidecar.syncImageGeneration();
		// The host's own reply-language, prompt-suggestion and account-rotation settings apply: nothing goes over the link.
		sidecar.syncReplyLanguage();
		sidecar.syncNextPrompt();
		sidecar.syncAutoTitle();
		sidecar.syncAccountRotation();
		expect(sidecar.adoptCwd("/canonical/p")).toBe(false);
		expect(sidecar.adoptCwd("/elsewhere")).toBe(true);
		sidecar.restart(undefined, "/s/next.jsonl");
		await settle();
		expect(link.sent.slice(-4).map(request => [request.method, request.params])).toEqual([
			["tab.sideChannel", { rtab: "tab-1", frame: { type: "host_tool_result", id: "ht-1" } }],
			["tab.syncImageGeneration", { rtab: "tab-1" }],
			["tab.adoptCwd", { rtab: "tab-1", cwd: "/elsewhere" }],
			["tab.restart", { rtab: "tab-1", sessionPath: "/s/next.jsonl" }],
		]);
	});

	it("tells the host whether a window here shows the tab, after the open and on each change", async () => {
		const { link, sidecar } = setup();
		// Before the open nothing goes: the open itself is followed by the current answer.
		sidecar.setShown("windows", true);
		sidecar.start();
		await settle();
		sidecar.setShown("windows", true);
		sidecar.setShown("windows", false);
		await settle();
		expect(link.sent.filter(request => request.method === "tab.shown").map(request => request.params)).toEqual([
			{ rtab: "tab-1", shown: true },
			{ rtab: "tab-1", shown: false },
		]);
	});

	it("marks the statuses it derives from the link apart from the ones the host's omp reports", async () => {
		const { link, sidecar } = setup();
		const seen: Array<[string, boolean | undefined]> = [];
		sidecar.on("status", (payload: SidecarStatusPayload) => seen.push([payload.status, sidecar.statusFromLink]));
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("ready"));
		link.state = "offline";
		sidecar.linkStateChanged("offline");
		link.state = "online";
		link.attached = true;
		sidecar.linkStateChanged("online");
		await settle();
		sidecar.handleEvent(hostStatus("ready"));
		sidecar.handleEvent(hostStatus("restarting"));
		expect(seen).toEqual([
			["starting", true],
			["ready", false],
			["starting", true],
			["starting", true],
			["ready", false],
			["restarting", false],
		]);
	});

	it("hands the pool the host's reading of the turn, its retry saga included, and drops a malformed one", () => {
		const { sidecar } = setup();
		const runs: unknown[] = [];
		sidecar.on("hostRun", run => runs.push(run));
		sidecar.handleEvent({ rtab: "tab-1", name: "run", arg: { running: true, turn: false, elapsedMs: 1200 } });
		sidecar.handleEvent({ rtab: "tab-1", name: "run", arg: { running: "yes" } });
		const saga = {
			attempt: 1,
			maxAttempts: 3,
			delayMs: 2000,
			errorMessage: "socket closed",
			elapsedMs: 900,
			ended: false,
		};
		sidecar.handleEvent({ rtab: "tab-1", name: "run", arg: { running: true, turn: true, elapsedMs: 5000, saga } });
		expect(runs).toEqual([
			{ running: true, turn: false, elapsedMs: 1200 },
			{ running: true, turn: true, elapsedMs: 5000, saga },
		]);
	});

	it("keeps each terminal event's stamp with its own outcome through the link decoder", () => {
		const { sidecar } = setup();
		const received = vi.fn();
		sidecar.on("events", received);
		const message = { role: "assistant", timestamp: 42, content: "first reply", stopReason: "stop" };
		const first = { type: "agent_end", messages: [message], hostTurn: { omp: "a", turn: 1 } };
		const second = { type: "auto_retry_end", success: false, finalError: "failed", hostTurn: { omp: "a", turn: 2 } };
		const start = { type: "agent_start" };
		const endMessage = { type: "message_end", message };
		const wire = [endMessage, { ...first, messages: [{ "~sent": "assistant\u000042" }] }, start, second];
		sidecar.handleEvent({ rtab: "tab-1", name: "events", arg: wire });
		expect(received).toHaveBeenCalledWith(
			[
				endMessage,
				{ type: first.type, messages: first.messages },
				start,
				{ type: second.type, success: false, finalError: "failed" },
			],
			[endMessage, first, start, second],
		);
	});

	it("hands over a stamped re-attach reading with its outcome only for the omp that reports status", () => {
		const { sidecar } = setup();
		const run = vi.fn();
		sidecar.on("hostRun", run);
		const reading = {
			running: false,
			turn: false,
			hostTurn: { omp: "a", turn: 7 },
			lastRun: { stopReason: "stop", reply: "finished while offline" },
		};
		sidecar.handleEvent({ rtab: "tab-1", name: "run", arg: reading });
		sidecar.handleEvent(hostStatus("ready", { omp: "b" }));
		expect(run).not.toHaveBeenCalled();
		sidecar.handleEvent({ rtab: "tab-1", name: "run", arg: reading });
		sidecar.handleEvent(hostStatus("ready", { omp: "a" }));
		expect(run.mock.calls).toEqual([[reading]]);
	});

	it("forwards only the reporting omp's zero-turn status as an initial close stamp", () => {
		const { sidecar } = setup();
		const stamps: unknown[] = [];
		sidecar.on("status", (_status, stamp) => stamps.push(stamp));
		const zero = { omp: "a", turn: 0 };
		sidecar.handleEvent(hostStatus("ready", { omp: "a", hostTurn: { omp: "b", turn: 0 } }));
		sidecar.handleEvent(hostStatus("ready", { omp: "a", hostTurn: { omp: "a", turn: 3 } }));
		sidecar.handleEvent(hostStatus("starting", { omp: "a", hostTurn: zero }));
		sidecar.handleEvent(hostStatus("ready", { omp: "a", hostTurn: zero }));
		expect(stamps).toEqual([undefined, undefined, undefined, zero]);
	});

	it.each(["new", undefined])("resets the old omp before reporting its replacement %s", async omp => {
		const { sidecar, link } = setup();
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("ready", { omp: "old" }));
		link.state = "offline";
		sidecar.linkStateChanged("offline");
		link.state = "online";
		link.attached = true;
		sidecar.linkStateChanged("online");
		await settle();
		const seen: unknown[] = [];
		sidecar.on("status", (status: SidecarStatusPayload) => seen.push([status.status, sidecar.statusFromLink]));
		sidecar.on("hostRun", reading => seen.push(reading));
		const reading = { running: false, turn: false, hostTurn: { omp: "new", turn: 0 } };
		if (omp) sidecar.handleEvent({ rtab: "tab-1", name: "run", arg: reading });
		sidecar.handleEvent(hostStatus("ready", omp ? { omp, hostTurn: reading.hostTurn } : {}));
		expect(seen).toEqual([["starting", true], ...(omp ? [reading] : []), ["ready", false]]);
	});

	describe("a re-attach after a lost link", () => {
		/** Start on omp `first`, lose the link, re-attach (`attached`), and return what the page heard from then on. */
		async function reattach(first: string | undefined, attached: boolean, again?: string): Promise<unknown[]> {
			const { link, sidecar, statuses } = setup();
			sidecar.start();
			await settle();
			sidecar.handleEvent(hostStatus("ready", first === undefined ? {} : { omp: first }));
			link.state = "offline";
			sidecar.linkStateChanged("offline");
			const from = statuses.length;
			link.state = "online";
			link.attached = attached;
			sidecar.linkStateChanged("online");
			await settle();
			if (again !== undefined) sidecar.handleEvent(hostStatus("ready", { omp: again }));
			return statuses.slice(from).map(({ status, reconnecting }) => (reconnecting ? `${status} (kept)` : status));
		}

		it("keeps the page while the host re-sends the omp it shows", async () => {
			expect(await reattach("omp-1", true, "omp-1")).toEqual(["starting (kept)", "ready"]);
		});

		it("starts the page over when the host's omp restarted while the link was down", async () => {
			expect(await reattach("omp-1", true, "omp-2")).toEqual(["starting (kept)", "starting", "ready"]);
		});

		it("starts the page over when the host no longer held the tab", async () => {
			expect(await reattach("omp-1", false)).toEqual(["starting (kept)", "starting"]);
		});

		it("starts the page over for a host that does not name its omp", async () => {
			expect(await reattach(undefined, true, "omp-1")).toEqual(["starting", "ready"]);
		});
	});

	it("reports a host's refusal to re-attach as the host's status, not a link blip", async () => {
		const { link, sidecar } = setup();
		const seen: Array<[string, boolean | undefined]> = [];
		sidecar.on("status", (payload: SidecarStatusPayload) => seen.push([payload.status, sidecar.statusFromLink]));
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("ready"));
		link.state = "offline";
		sidecar.linkStateChanged("offline");
		// The link is back, but the host no longer runs that tab and has no workspace to open it in.
		link.state = "online";
		link.handlers["tab.open"] = () => {
			throw new Error("No workspace");
		};
		sidecar.linkStateChanged("online");
		await settle();
		expect(seen.at(-1)).toEqual(["error", false]);
		expect(sidecar.statusPayload).toMatchObject({ status: "error", message: "No workspace" });
	});

	it("passes on a host tab's wait for another omp there to let go of its session, so the pane shows a wait", async () => {
		const { sidecar } = setup();
		sidecar.start();
		await settle();
		sidecar.handleEvent(
			hostStatus("error", { statusPayload: { message: "still open in another omp", sessionHeld: true } }),
		);
		expect(sidecar.statusPayload).toMatchObject({ status: "error", sessionHeld: true });
	});

	it("shows a host tab held for an account as waiting for one, not as failed", async () => {
		const { sidecar } = setup();
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("error", { statusPayload: { needsAccount: true } }));
		expect(sidecar.statusPayload).toEqual({ status: "waiting", cwd: "/canonical/p", needsAccount: true });
		sidecar.handleEvent(hostStatus("error", { statusPayload: { message: "No workspace" } }));
		expect(sidecar.statusPayload).toEqual({ status: "error", cwd: "/canonical/p", message: "No workspace" });
	});

	it("hands a host's session_deleted refusal to the pool as a deleted session, never an error tab", async () => {
		const { link, sidecar, statuses } = setup();
		const deleted: Array<string | null> = [];
		sidecar.on("sessionDeleted", (sessionPath: string | null) => deleted.push(sessionPath));
		link.handlers["tab.open"] = () => {
			throw codedError("session_deleted", "Session was deleted");
		};
		sidecar.restart(undefined, "/s/gone.jsonl");
		await settle();
		expect(deleted).toEqual(["/s/gone.jsonl"]);
		expect(statuses.map(entry => entry.status)).not.toContain("error");
	});

	it("ends the paired view on the host's payloadless close notification", () => {
		const { sidecar } = setup();
		const ended = vi.fn();
		sidecar.on(VIEW_ENDED_EVENT, ended);
		sidecar.handleEvent(TabEventMessage.parse({ rtab: "tab-1", name: "viewEnded" }));
		expect(ended).toHaveBeenCalledOnce();
		expect(TabEventMessage.safeParse({ rtab: "tab-1", name: "events" }).success).toBe(false);
	});

	it("ends as a view whose window closed when the host says so on its return, never an error tab", async () => {
		const { link, sidecar, statuses } = setup();
		let ended = 0;
		sidecar.on(VIEW_ENDED_EVENT, () => ended++);
		link.handlers["tab.open"] = () => {
			throw codedError("view_ended", "The tab this one showed was closed on the host");
		};
		sidecar.restart(undefined, "/s/closed.jsonl");
		await settle();
		expect(ended).toBe(1);
		expect(statuses.map(entry => entry.status)).not.toContain("error");
	});

	// The owner's report (7 Nov 2026): a session another device's tab held on the host opened here as a dead tab whose
	// banner said omp failed to start.
	it("hands a host's session_open_in_tab refusal to the pool with the tab that holds it, never an error tab", async () => {
		const holder = { device: "device-y", rtab: "y1", name: "Laptop" };
		const named = setup();
		const shown: unknown[] = [];
		named.sidecar.on("shownElsewhere", (held: unknown) => shown.push(held));
		named.link.handlers["tab.open"] = () => {
			throw Object.assign(codedError("session_open_in_tab", "Session is already open in another tab on the host"), {
				holder,
			});
		};
		named.sidecar.restart(undefined, "/s/held.jsonl");
		await settle();
		expect(shown).toEqual([holder]);
		expect(named.statuses.map(entry => entry.status)).not.toContain("error");

		// An older host names no holder: the pool still closes the tab.
		const older = setup();
		const unnamed: unknown[] = [];
		older.sidecar.on("shownElsewhere", (held: unknown) => unnamed.push(held));
		older.link.handlers["tab.open"] = () => {
			throw codedError("session_open_in_tab", "Session is already open in another tab on the host");
		};
		older.sidecar.restart(undefined, "/s/held.jsonl");
		await settle();
		expect(unnamed).toEqual([null]);
		expect(older.statuses.map(entry => entry.status)).not.toContain("error");
	});

	// The user's report (29 Oct 2026): a device's relaunch restored its tabs on two sessions whose worktrees the host's
	// disk care had removed once their work landed; the one on screen opened, was refused, and stayed an error tab that
	// kept the finished session listed.
	it("hands a host's missing-folder refusal of a finished Momo worktree to the pool to close; any other folder stays an error", async () => {
		const finished = setup({ cwd: "/Users/kim/.omp/wt/gui-f-07-e-contracts-3795397" });
		const missing = () => {
			throw codedError("session_folder_missing", "The folder this session belongs in no longer exists");
		};
		let gone = 0;
		finished.sidecar.on("folderGone", () => gone++);
		finished.link.handlers["tab.open"] = missing;
		finished.sidecar.restart(undefined, "/s/f07.jsonl");
		await settle();
		expect(gone).toBe(1);
		expect(finished.statuses.map(entry => entry.status)).not.toContain("error");

		// A project folder that is gone is not finished work: the tab says so and stays.
		const plain = setup({ cwd: "/tmp/scratch-3" });
		let plainGone = 0;
		plain.sidecar.on("folderGone", () => plainGone++);
		plain.link.handlers["tab.open"] = missing;
		plain.sidecar.restart(undefined, "/s/scratch.jsonl");
		await settle();
		expect(plainGone).toBe(0);
		expect(plain.statuses.at(-1)?.status).toBe("error");
	});

	it("hands on the open asks the host re-sends with each re-attach, and ignores a malformed list", async () => {
		const { link, sidecar } = setup();
		const ask = { type: "extension_ui_request", id: "ask-1", method: "ask", questions: [] };
		const approval = {
			type: "extension_ui_request",
			id: "ok-1",
			method: "select",
			title: "Allow tool: x",
			options: [],
		};
		let hostAsks: unknown = [ask];
		// The host still holds the tab: it sends the live status and its omp's open asks ahead of the answer.
		link.attached = true;
		link.handlers["tab.open"] = params => {
			sidecar.handleEvent(hostStatus("ready"));
			sidecar.handleEvent({ rtab: "tab-1", name: "openAsks", arg: hostAsks });
			return { cwd: `/canonical${String(params.cwd)}`, kind: "agent", attached: link.attached };
		};
		const lists: unknown[] = [];
		sidecar.on("openAsks", (requests: unknown) => lists.push(requests));
		const seen: string[] = [];
		sidecar.on("status", (payload: SidecarStatusPayload) => seen.push(payload.status));
		sidecar.on("openAsks", () => seen.push("openAsks"));
		sidecar.start();
		await settle();
		expect(lists).toEqual([[ask]]);

		// The link drops and comes back: the reconnect's `starting` comes first, then the host's list.
		const reconnect = async (asks: unknown) => {
			hostAsks = asks;
			link.state = "offline";
			sidecar.linkStateChanged("offline");
			link.state = "online";
			seen.length = 0;
			sidecar.linkStateChanged("online");
			await settle();
		};
		await reconnect([approval]);
		expect(seen).toEqual(["starting", "ready", "openAsks"]);
		expect(lists.at(-1)).toEqual([approval]);
		// The host's omp restarted while the link was down: nothing is open any more.
		await reconnect([]);
		expect(lists.at(-1)).toEqual([]);

		// A list that names a non-blocking request, or an entry without an id, replaces nothing.
		const before = lists.length;
		await reconnect([ask, { type: "extension_ui_request", id: "n", method: "notify", message: "hi" }]);
		await reconnect([{ type: "extension_ui_request", method: "confirm" }]);
		await reconnect({ id: "ask-1" });
		expect(lists).toHaveLength(before);
	});

	it("hands on the sign-ins the host reports running, and ignores a malformed report", () => {
		const { sidecar } = setup();
		const reports: unknown[] = [];
		sidecar.on("signIn", (arg: unknown) => reports.push(arg));
		sidecar.handleEvent({ rtab: "tab-1", name: "signIn", arg: { active: ["anthropic"] } });
		sidecar.handleEvent({
			rtab: "tab-1",
			name: "signIn",
			arg: { active: [], ended: { providerId: "anthropic", error: null } },
		});
		sidecar.handleEvent({ rtab: "tab-1", name: "signIn", arg: { active: "anthropic" } });
		sidecar.handleEvent({ rtab: "tab-1", name: "signIn", arg: { active: [], ended: { providerId: "anthropic" } } });
		expect(reports).toEqual([
			{ active: ["anthropic"] },
			{ active: [], ended: { providerId: "anthropic", error: null } },
		]);
	});

	it("stands in on this computer's loopback for the host's sign-in callback while the host's login runs", async () => {
		const probe = createNetServer();
		const bound = Promise.withResolvers<void>();
		probe.listen({ host: "127.0.0.1", port: 0 }, () => bound.resolve());
		await bound.promise;
		const port = (probe.address() as AddressInfo).port;
		const closed = Promise.withResolvers<void>();
		probe.close(() => closed.resolve());
		await closed.promise;

		const failure = () => ({ title: "Not finished", message: "Paste the address" });
		const { link, sidecar } = setup({ signInRelay: { failure } });
		link.handlers[SIGN_IN_CALLBACK_METHOD] = () => ({ status: 200, contentType: "text/plain", body: "Signed in." });
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("ready"));
		const relays: unknown[] = [];
		sidecar.on("signInRelay", (state: unknown) => relays.push(state));
		const openUrl = {
			type: "extension_ui_request",
			id: "url-1",
			method: "open_url",
			url: `https://claude.ai/oauth/authorize?redirect_uri=${encodeURIComponent(`http://127.0.0.1:${port}/callback`)}&state=xyz`,
			launchUrl: `http://127.0.0.1:${port}/launch`,
		};

		// A page raised outside a sign-in the host runs is no callback to stand in for.
		sidecar.handleEvent({ rtab: "tab-1", name: "extensionUi", arg: openUrl });
		await settle();
		expect(relays).toEqual([]);

		sidecar.handleEvent({ rtab: "tab-1", name: "signIn", arg: { active: ["anthropic"] } });
		sidecar.handleEvent({ rtab: "tab-1", name: "extensionUi", arg: openUrl });
		await vi.waitFor(() => expect(relays).toEqual([{ listening: true }]));
		const page = await fetch(`http://127.0.0.1:${port}/callback?code=abc&state=xyz`);
		expect(await page.text()).toBe("Signed in.");
		expect(
			link.sent.filter(request => request.method === SIGN_IN_CALLBACK_METHOD).map(request => request.params),
		).toEqual([{ rtab: "tab-1", path: "/callback", query: "code=abc&state=xyz" }]);

		// The host's login ended: the stand-in goes, and the page hears there is none.
		sidecar.handleEvent({ rtab: "tab-1", name: "extensionUi", arg: openUrl });
		await vi.waitFor(() => expect(relays.at(-1)).toEqual({ listening: true }));
		sidecar.handleEvent({
			rtab: "tab-1",
			name: "signIn",
			arg: { active: [], ended: { providerId: "anthropic", error: null } },
		});
		expect(relays.at(-1)).toBeNull();
		// The close reaches the core's stand-in a moment later: a callback in that moment hears 409 and never reaches
		// the host, and once it arrives nothing listens.
		const late = await fetch(`http://127.0.0.1:${port}/callback?code=abc&state=xyz`).then(
			page => page.status,
			() => "refused",
		);
		expect([409, "refused"]).toContain(late);
		await vi.waitFor(() => expect(fetch(`http://127.0.0.1:${port}/callback?code=abc&state=xyz`)).rejects.toThrow());
		expect(
			link.sent.filter(request => request.method === SIGN_IN_CALLBACK_METHOD).map(request => request.params),
		).toHaveLength(1);
		sidecar.dispose();
	});

	it("reads an unreachable host as reconnecting, never an error, refuses commands meanwhile and comes back up", async () => {
		const { link, sidecar, statuses } = setup();
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("ready"));
		sidecar.handleEvent({ rtab: "tab-1", name: "session", arg: { sessionId: "s1", sessionFile: "/s/one.jsonl" } });

		link.state = "offline";
		sidecar.linkStateChanged("offline");
		expect(sidecar.status).toBe("starting");
		expect(sidecar.offline).toBe(true);
		expect(sidecar.processAlive).toBe(false);
		// The page keeps what it shows: the host may still run that omp.
		expect(statuses.at(-1)).toEqual({
			status: "starting",
			cwd: "/canonical/p",
			reconnecting: true,
			message: "Device offline",
		});
		// Flapping between connecting and offline during backoff reports once.
		sidecar.linkStateChanged("connecting");
		sidecar.linkStateChanged("offline");
		expect(statuses.filter(status => status.message === "Device offline")).toHaveLength(1);

		const refused = await sidecar.rpcClient?.command({ type: "get_state" }).catch((error: unknown) => error);
		expect(ipcErrorCode(refused)).toBe("remote_offline");

		link.state = "online";
		link.attached = true;
		sidecar.linkStateChanged("online");
		await settle();
		sidecar.handleEvent(hostStatus("ready"));
		expect(sidecar.status).toBe("ready");
		expect(statuses.map(status => status.status)).not.toContain("error");
	});

	it("preserves a host refusal and distinguishes a lost reply from a locally oversized submission", async () => {
		const { link, sidecar } = setup();
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("ready"));
		for (const type of ["prompt", "steer", "follow_up"] as const) {
			const submit = () => sidecar.rpcClient!.command({ type, message: "look" });
			link.handlers["tab.command"] = () => ({
				type: "response",
				command: type,
				success: false,
				code: "invalid_params",
				error: "invalid image",
			});
			await expect(submit()).resolves.toMatchObject({ code: "invalid_params" });
			for (const code of ["too_large", "timeout", "remote_offline"]) {
				link.handlers["tab.command"] = () => {
					throw Object.assign(new Error(code), { code });
				};
				await expect(submit()).resolves.toMatchObject({
					code: code === "too_large" ? "preflight_rejected" : "rpc_delivery_unknown",
				});
			}
		}
	});

	it("refuses a user's answer with remote_offline while the link is down, so its card stays answerable", async () => {
		const { link, sidecar } = setup();
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("ready"));
		link.state = "offline";
		sidecar.linkStateChanged("offline");

		const sentBefore = link.sent.length;
		let thrown: unknown;
		try {
			sidecar.sendSideChannel({ type: "extension_ui_response", id: "x", confirmed: true });
		} catch (error) {
			thrown = error;
		}
		expect(ipcErrorCode(thrown)).toBe("remote_offline");
		expect(link.sent).toHaveLength(sentBefore);

		// Back online and re-attached, the same answer goes through.
		link.state = "online";
		link.attached = true;
		sidecar.linkStateChanged("online");
		await settle();
		sidecar.sendSideChannel({ type: "extension_ui_response", id: "x", confirmed: true });
		await settle();
		expect(link.sent.at(-1)).toMatchObject({
			method: "tab.sideChannel",
			params: { rtab: "tab-1", frame: { type: "extension_ui_response", id: "x", confirmed: true } },
		});
	});

	it("keeps replies to the host's tool calls through a link drop and sends them once the host tab is re-attached", async () => {
		const { link, sidecar } = setup();
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("ready"));
		link.state = "offline";
		sidecar.linkStateChanged("offline");

		sidecar.sendSideChannel({ type: "host_tool_result", id: "ht-1" });
		sidecar.sendSideChannel({ type: "host_uri_result", id: "hu-1", isError: true });
		expect(link.methods()).not.toContain("tab.sideChannel");

		link.state = "online";
		link.attached = true;
		sidecar.linkStateChanged("online");
		await settle();
		expect(
			link.sent.filter(request => request.method === "tab.sideChannel").map(request => request.params.frame),
		).toEqual([
			{ type: "host_tool_result", id: "ht-1" },
			{ type: "host_uri_result", id: "hu-1", isError: true },
		]);
	});

	it("drops those replies when the host started a new omp, which never made the calls", async () => {
		const { link, sidecar } = setup();
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("ready"));
		link.state = "offline";
		sidecar.linkStateChanged("offline");
		sidecar.sendSideChannel({ type: "host_tool_result", id: "ht-1" });

		link.state = "online";
		link.attached = false;
		sidecar.linkStateChanged("online");
		await settle();
		expect(link.methods()).not.toContain("tab.sideChannel");
	});

	it("keeps a reply the link dropped under for the next link", async () => {
		const { link, sidecar } = setup();
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("ready"));
		link.handlers["tab.sideChannel"] = () => {
			throw Object.assign(new Error("host-b is offline"), { code: "remote_offline" });
		};
		sidecar.sendSideChannel({ type: "host_tool_result", id: "ht-1" });
		await settle();
		delete link.handlers["tab.sideChannel"];

		link.state = "offline";
		sidecar.linkStateChanged("offline");
		link.state = "online";
		link.attached = true;
		const before = link.sent.length;
		sidecar.linkStateChanged("online");
		await settle();
		expect(
			link.sent
				.slice(before)
				.filter(request => request.method === "tab.sideChannel")
				.map(request => request.params.frame),
		).toEqual([{ type: "host_tool_result", id: "ht-1" }]);
	});

	it("rejects a user's answer the link drops mid-send, and one the host refuses, so its card stays", async () => {
		const { link, sidecar } = setup();
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("ready"));
		link.handlers["tab.sideChannel"] = () => {
			throw Object.assign(new Error("host-b is offline"), { code: "remote_offline" });
		};
		const answer = { type: "extension_ui_response", id: "x", confirmed: true };
		const dropped = Promise.resolve(sidecar.sendSideChannel(answer));
		await expect(dropped).rejects.toSatisfy(error => ipcErrorCode(error) === "remote_offline");

		link.handlers["tab.sideChannel"] = () => {
			throw new Error("Unknown tab");
		};
		await expect(Promise.resolve(sidecar.sendSideChannel(answer))).rejects.toThrow("Unknown tab");

		delete link.handlers["tab.sideChannel"];
		await expect(Promise.resolve(sidecar.sendSideChannel(answer))).resolves.toBeUndefined();
	});

	it("sends an answer only after the host finished re-attaching the tab", async () => {
		const { link, sidecar } = setup();
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("ready"));
		link.state = "offline";
		sidecar.linkStateChanged("offline");

		// The re-attach is still on its way when the answer arrives.
		const { promise: reopened, resolve: reopen } = Promise.withResolvers<unknown>();
		link.handlers["tab.open"] = () => reopened;
		link.state = "online";
		sidecar.linkStateChanged("online");
		await settle();
		const sent = Promise.resolve(sidecar.sendSideChannel({ type: "extension_ui_response", id: "x", value: "a" }));
		await settle();
		expect(link.methods().at(-1)).toBe("tab.open");
		reopen({ cwd: "/canonical/p", kind: "agent", attached: true });
		await sent;
		expect(link.methods().slice(-1)).toEqual(["tab.sideChannel"]);
	});

	it("closes its host tab on dispose, or hands the close to its owner when the host cannot be reached", async () => {
		const online = setup();
		online.sidecar.start();
		await settle();
		online.sidecar.dispose();
		await settle();
		expect(online.link.methods().at(-1)).toBe("tab.close");
		expect(online.deferredCloses).toEqual([]);

		const offline = setup();
		offline.sidecar.start();
		await settle();
		offline.sidecar.handleEvent(hostStatus("ready"));
		offline.link.state = "offline";
		offline.sidecar.linkStateChanged("offline");
		offline.sidecar.dispose();
		expect(offline.deferredCloses).toEqual(["tab-1"]);

		// The link drops under the close itself.
		const dropping = setup();
		dropping.sidecar.start();
		await settle();
		dropping.link.handlers["tab.close"] = () => {
			throw Object.assign(new Error("host-b is offline"), { code: "remote_offline" });
		};
		dropping.sidecar.dispose();
		await settle();
		expect(dropping.deferredCloses).toEqual(["tab-1"]);

		// A tab never opened on the host has nothing to close there.
		const unopened = setup();
		unopened.link.state = "offline";
		unopened.sidecar.dispose();
		expect(unopened.deferredCloses).toEqual([]);
	});

	describe("closing only the finished turn on the host", () => {
		const expectedTurn = { omp: "omp-1", turn: 3 };

		it.each([false, "yes", {}])("keeps the tab callable when the host answers %j", async answer => {
			const { link, sidecar, disposed, deferredCloses } = setup();
			sidecar.start();
			await settle();
			sidecar.handleEvent(hostStatus("ready", { omp: expectedTurn.omp }));
			link.handlers["tab.close"] = () => answer;
			expect(await sidecar.closeHostTurn(expectedTurn)).toBe(false);
			expect(link.sent.at(-1)?.params).toEqual({ rtab: "tab-1", expectedTurn });
			expect(await sidecar.rpcClient?.command({ type: "get_state" })).toMatchObject({ success: true });
			expect(disposed).toEqual([]);
			expect(deferredCloses).toEqual([]);
			sidecar.dispose();
			expect(link.sent.at(-1)?.params).toEqual({ rtab: "tab-1" });
		});

		it.each([true, null])("accepts %j once without a second close on disposal", async answer => {
			const { link, sidecar, disposed, deferredCloses } = setup();
			sidecar.start();
			await settle();
			const stamp = answer === true ? expectedTurn : null;
			sidecar.handleEvent(hostStatus("ready", stamp ? { omp: stamp.omp } : {}));
			link.handlers["tab.close"] = () => answer;
			const client = sidecar.rpcClient;
			expect(await sidecar.closeHostTurn(stamp)).toBe(true);
			expect(sidecar.rpcClient).toBeNull();
			await expect(client?.command({ type: "get_state" })).rejects.toSatisfy(
				error => ipcErrorCode(error) === "sidecar_not_connected",
			);
			expect(await sidecar.closeHostTurn(stamp ? { ...stamp } : null)).toBe(true);
			expect(await sidecar.closeHostTurn({ ...expectedTurn, turn: 4 })).toBe(false);
			expect(await sidecar.closeHostTurn({ omp: "replacement", turn: 3 })).toBe(false);
			sidecar.dispose();
			expect(disposed).toEqual([1]);
			expect(link.sent.filter(r => r.method === "tab.close").map(r => r.params)).toEqual([
				{ rtab: "tab-1", expectedTurn: stamp },
			]);
			expect(deferredCloses).toEqual([]);
		});

		it.each(["restart", "relink"])("does not reuse a close acceptance after %s", async change => {
			const { link, sidecar } = setup();
			sidecar.start();
			await settle();
			sidecar.handleEvent(hostStatus("ready", { omp: expectedTurn.omp }));
			link.handlers["tab.close"] = () => true;
			expect(await sidecar.closeHostTurn(expectedTurn)).toBe(true);

			const current = change === "restart" ? link : new FakeLink();
			current.handlers["tab.close"] = () => false;
			if (change === "restart") sidecar.restart();
			else sidecar.relink(current);
			await settle();
			expect(await sidecar.closeHostTurn(expectedTurn)).toBe(false);
			expect(current.sent.at(-1)?.params).toEqual({ rtab: "tab-1", expectedTurn });
			sidecar.dispose();
			expect(current.sent.at(-1)?.params).toEqual(
				change === "restart" ? { rtab: "tab-1" } : { rtab: "tab-1", expectedTurn },
			);
		});

		it("closeHostIfIdle uses dedicated tab.closeIfIdle, fails closed on legacy hosts, allows idle viewing tabs, and suppresses duplicate close", async () => {
			const { link, sidecar, disposed, deferredCloses } = setup();
			sidecar.start();
			await settle();
			sidecar.handleEvent(hostStatus("ready", { omp: expectedTurn.omp }));

			// Legacy/older host that does not support tab.closeIfIdle rejects with `unsupported`: fail closed!
			link.handlers["tab.closeIfIdle"] = () => {
				throw codedError("unsupported", "Unknown method tab.closeIfIdle");
			};
			expect(await sidecar.closeHostIfIdle()).toBe(false);
			expect(link.sent.at(-1)?.method).toBe("tab.closeIfIdle");
			expect(await sidecar.rpcClient?.command({ type: "get_state" })).toMatchObject({ success: true });

			// Non-true answers (null/false) also fail closed so nothing is closed without explicit acceptance.
			link.handlers["tab.closeIfIdle"] = () => null;
			expect(await sidecar.closeHostIfIdle()).toBe(false);
			link.handlers["tab.closeIfIdle"] = () => false;
			expect(await sidecar.closeHostIfIdle()).toBe(false);
			expect(disposed).toEqual([]);

			link.handlers["tab.closeIfIdle"] = () => true;
			expect(await sidecar.closeHostIfIdle()).toBe(true);
			expect(sidecar.rpcClient).toBeNull();
			sidecar.dispose();
			expect(disposed).toEqual([1]);
			expect(link.sent.filter(r => r.method === "tab.close")).toEqual([]);
			expect(deferredCloses).toEqual([]);

			// Viewing an idle host-window tab (`viewing: true`) also succeeds via tab.closeIfIdle.
			const viewed = setup();
			viewed.link.handlers["tab.open"] = () => ({ cwd: "/repo", kind: "agent", attached: false, viewing: true });
			viewed.sidecar.start();
			await settle();
			expect(viewed.sidecar.shared).toBe(true);
			viewed.link.handlers["tab.closeIfIdle"] = () => true;
			expect(await viewed.sidecar.closeHostIfIdle()).toBe(true);
			viewed.sidecar.dispose();
			expect(viewed.link.sent.filter(r => r.method === "tab.close")).toEqual([]);
		});

		it("does not retry a dropped or offline close when the link returns", async () => {
			const { link, sidecar, deferredCloses } = setup();
			sidecar.start();
			await settle();
			sidecar.handleEvent(hostStatus("ready", { omp: expectedTurn.omp }));
			link.handlers["tab.close"] = () => {
				link.state = "offline";
				sidecar.linkStateChanged("offline");
				throw codedError("remote_offline", "lost");
			};
			expect(await sidecar.closeHostTurn(expectedTurn)).toBe(false);
			expect(await sidecar.closeHostTurn(expectedTurn)).toBe(false);
			link.state = "online";
			link.attached = true;
			sidecar.linkStateChanged("online");
			await settle();
			expect(await sidecar.rpcClient?.command({ type: "get_state" })).toMatchObject({ success: true });
			expect(link.methods().filter(m => m === "tab.close")).toHaveLength(1);
			expect(deferredCloses).toEqual([]);
		});

		it("does not bind an old link's late acceptance to a reopened tab", async () => {
			const { link, sidecar } = setup();
			sidecar.start();
			await settle();
			const ack = Promise.withResolvers<boolean>();
			link.handlers["tab.close"] = () => ack.promise;
			const closing = sidecar.closeHostTurn(expectedTurn);
			expect(await sidecar.closeHostTurn(null)).toBe(false);
			expect(link.methods().filter(m => m === "tab.close")).toHaveLength(1);
			const replacement = new FakeLink();
			sidecar.relink(replacement);
			await settle();
			ack.resolve(true);
			expect(await closing).toBe(false);
			expect(await sidecar.rpcClient?.command({ type: "get_state" })).toMatchObject({ success: true });
			sidecar.dispose();
			expect(replacement.sent.at(-1)?.params).toEqual({ rtab: "tab-1" });
		});
	});

	it("leaves its host tab running when the app quits with its work to continue, and closes it otherwise", async () => {
		let quitting = true;
		const online = setup({ keepOnHost: () => quitting });
		online.sidecar.start();
		await settle();
		online.sidecar.handleEvent(hostStatus("ready"));
		online.sidecar.dispose();
		await settle();
		// The host owns the turn it runs: it keeps the tab through its grace period and the relaunched device adopts it.
		expect(online.link.methods()).not.toContain("tab.close");
		expect(online.deferredCloses).toEqual([]);

		const offline = setup({ keepOnHost: () => quitting });
		offline.sidecar.start();
		await settle();
		offline.link.state = "offline";
		offline.sidecar.linkStateChanged("offline");
		offline.sidecar.dispose();
		expect(offline.deferredCloses).toEqual([]);

		quitting = false;
		const closed = setup({ keepOnHost: () => quitting });
		closed.sidecar.start();
		await settle();
		closed.sidecar.dispose();
		await settle();
		expect(closed.link.methods().at(-1)).toBe("tab.close");
	});

	it("passes on the host's delete of its session", () => {
		const { sidecar } = setup();
		const deleted: Array<string | null> = [];
		sidecar.on("sessionDeleted", (path: string | null) => deleted.push(path));
		sidecar.handleEvent({ rtab: "tab-1", name: "sessionDeleted", arg: "/s/one.jsonl" });
		sidecar.handleEvent({ rtab: "tab-1", name: "sessionDeleted", arg: 7 });
		expect(deleted).toEqual(["/s/one.jsonl"]);
	});

	it("resumes when the link returns: re-attaches a running host tab, or restarts on the newest session", async () => {
		const { link, sidecar } = setup();
		sidecar.start();
		await settle();
		sidecar.handleEvent(hostStatus("ready"));
		sidecar.handleEvent({ rtab: "tab-1", name: "session", arg: { sessionId: "s1", sessionFile: "/s/one.jsonl" } });

		// Within the host's grace period: re-attach, no new start.
		link.state = "offline";
		sidecar.linkStateChanged("offline");
		link.state = "online";
		link.attached = true;
		const before = link.sent.length;
		sidecar.linkStateChanged("online");
		expect(sidecar.status).toBe("starting");
		await settle();
		expect(link.sent.slice(before).map(request => request.method)).toEqual(["tab.open", "tab.shown"]);
		expect(link.sent[before]?.params).toMatchObject({ sessionPath: "/s/one.jsonl" });
		sidecar.handleEvent(hostStatus("ready"));
		expect(sidecar.status).toBe("ready");
		expect(sidecar.offline).toBe(false);

		// After the grace period the host forgot the tab: open + start resume the session file.
		link.state = "offline";
		sidecar.linkStateChanged("offline");
		link.state = "online";
		link.attached = false;
		const later = link.sent.length;
		sidecar.linkStateChanged("online");
		await settle();
		expect(link.sent.slice(later).map(request => request.method)).toEqual(["tab.open", "tab.shown", "tab.start"]);
	});

	it("never brings up a tab nobody started, and closes its host tab on dispose", async () => {
		const { link, sidecar, disposed } = setup();
		link.state = "offline";
		sidecar.linkStateChanged("offline");
		link.state = "online";
		sidecar.linkStateChanged("online");
		await settle();
		expect(sidecar.status).toBe("asleep");
		expect(link.sent).toEqual([]);

		sidecar.start();
		await settle();
		sidecar.dispose();
		expect(link.methods().at(-1)).toBe("tab.close");
		expect(disposed).toEqual([1]);
		sidecar.dispose();
		expect(disposed).toEqual([1]);
	});

	it("mirrors the host's connection wait and sends the user's Cancel to the host", async () => {
		const { link, sidecar } = setup();
		const waits: boolean[] = [];
		sidecar.on("awaitingConnection", (awaiting: boolean) => waits.push(awaiting));
		sidecar.start();
		await settle();
		sidecar.handleEvent({ rtab: "tab-1", name: "awaitingConnection", arg: true });
		sidecar.handleEvent({ rtab: "tab-1", name: "awaitingConnection", arg: "yes" });
		sidecar.handleEvent({ rtab: "tab-1", name: "awaitingConnection", arg: false });
		expect(waits).toEqual([true, false]);

		await sidecar.cancelHostWait();
		expect(link.sent.at(-1)).toMatchObject({ method: "tab.cancelWait", params: { rtab: "tab-1" } });
		link.state = "offline";
		const refused = await sidecar.cancelHostWait().catch((error: unknown) => error);
		expect(ipcErrorCode(refused)).toBe("remote_offline");
	});

	it("mirrors the host's scheduled retry by this computer's clock; an unreadable one is dropped", async () => {
		const { sidecar } = setup();
		const retries: unknown[] = [];
		sidecar.on("scheduledRetry", (retry: unknown) => retries.push(retry));
		sidecar.start();
		await settle();
		const now = vi.spyOn(Date, "now").mockReturnValue(1_000_000);
		try {
			// The host sends what is left, never its own clock: the two computers' clocks may differ.
			sidecar.handleEvent({
				rtab: "tab-1",
				name: "scheduledRetry",
				arg: { remainingMs: 30_000, attempt: 1 },
			});
			sidecar.handleEvent({ rtab: "tab-1", name: "scheduledRetry", arg: { remainingMs: -5, attempt: 1 } });
			sidecar.handleEvent({ rtab: "tab-1", name: "scheduledRetry", arg: { at: 5, attempt: 1 } });
			sidecar.handleEvent({ rtab: "tab-1", name: "scheduledRetry", arg: null });
		} finally {
			now.mockRestore();
		}
		expect(retries).toEqual([{ at: 1_030_000, attempt: 1 }, undefined]);
	});

	it("starts a restored tab on its session without restarting the omp a host still runs for it", async () => {
		const { link, sidecar } = setup();
		link.attached = true;
		sidecar.restart(undefined, "/s/one.jsonl");
		await settle();
		expect(link.methods()).toEqual(["tab.open"]);
		expect(link.sent[0]?.params).toMatchObject({ sessionPath: "/s/one.jsonl" });

		// Once running, a restart is a restart.
		sidecar.handleEvent(hostStatus("ready"));
		sidecar.restart(undefined, "/s/one.jsonl");
		await settle();
		expect(link.methods()).toEqual(["tab.open", "tab.restart"]);
	});
});

describe("PendingTabCloses", () => {
	it("sends each deferred close once the link is back, and keeps one the link refuses", async () => {
		const closes = new PendingTabCloses();
		closes.defer("a");
		closes.defer("b");
		closes.defer("c");
		closes.cancel("c");
		const sent: string[] = [];
		closes.flush(async rtab => {
			sent.push(rtab);
			if (rtab === "b") throw Object.assign(new Error("offline"), { code: "remote_offline" });
		});
		await settle();
		expect(sent).toEqual(["a", "b"]);

		const again: string[] = [];
		closes.flush(async rtab => {
			again.push(rtab);
		});
		await settle();
		expect(again).toEqual(["b"]);
		closes.flush(async rtab => {
			again.push(rtab);
		});
		expect(again).toEqual(["b"]);
	});
});
