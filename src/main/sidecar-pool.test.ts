import { EventEmitter } from "node:events";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, expect, it, vi } from "vitest";
import { AGENT_CONTROL_REVIEW } from "../shared/agent-control";
import { codedError } from "../shared/ipc-error-codes";
import { IPC_COMMANDS, IPC_EVENTS, type IpcExtensionUiPayload, type IpcTabStatusPayload } from "../shared/ipc-types";
import { createOmpApi } from "../shared/omp-api";
import type {
	ExtensionUIRequest,
	RpcCommand,
	RpcResponse,
	SessionInfoUpdateFrame,
	SidecarStatus,
} from "../shared/rpc-types";
import { unsavedSessionKey } from "../shared/session-summary";
import { answeringBot } from "./agent-control/target-answer";
import { localBotChatOpener } from "./bot-chat-tab";
import { core } from "./core/process";
import { deletedSessions, initDeletedSessions } from "./deleted-sessions";
import { RemoteSidecar } from "./remote/remote-sidecar";
import type { SidecarSessionIdentity, SidecarStartGate } from "./sidecar";
import { SidecarPool, type TabActivity } from "./sidecar-pool";
import { type BotChatSpawn, type SidecarLike, VIEW_ENDED_EVENT } from "./sidecar-types";
import type { PersistedTabLayout } from "./tab-layout";
import { InterruptedTurnStore, TurnResume } from "./turn-resume";
import { BlobStore } from "./web/blobs";
import type { ClientWindow } from "./web/client-window";
import { WebWindows } from "./web/web-client-window";
import { TestRouterHost } from "./web/ws-router-test-rig";
import { withRemovalClaim } from "./worktree-removals";

// The core this file starts also sends the pool's pushes itself (`pages.rs`), for the comparison at the end.
process.env.MOMO_TEST_PAGES_SHADOW = "1";

/** Minimal SidecarManager stand-in: an EventEmitter with lifecycle recording. */
class FakeSidecar extends EventEmitter {
	started = false;
	disposed = false;
	restartArgs: Array<{ cwd: string | undefined; sessionPath: string | undefined }> = [];
	reloads: Array<{ reload: boolean; reconnect: string[] }> = [];
	/** Side-channel frames written via sendSideChannel (F-UI-ORIGIN assertions). */
	sentFrames: object[] = [];
	bridgeRequest?: SidecarLike["bridgeRequest"];
	/** What the next sendSideChannel throws (a paired host's tab with its link down). */
	sideChannelError: Error | undefined;
	/** What the next sendSideChannel's promise rejects with (the link dropped while the answer was on its way). */
	sideChannelRejection: Error | undefined;
	rpcCommands: RpcCommand[] = [];
	/** The levels the pool asked with `set_subagent_subscription`, kept apart from the commands a test sends. */
	subagentLevels: string[] = [];
	/** Every `setShown` the pool made, in order. */
	shownCalls: Array<[viewer: string, shown: boolean]> = [];
	setShown(viewer: string, shown: boolean): void {
		this.shownCalls.push([viewer, shown]);
	}
	constructor(public cwd: string) {
		super();
	}
	adoptCwd(cwd: string): boolean {
		if (cwd === this.cwd) return false;
		this.cwd = cwd;
		return true;
	}
	get status(): SidecarStatus {
		return this.currentStatus;
	}
	/**
	 * A manager exists before any process does: `start()` is what reports
	 * `starting`, exactly like SidecarManager.
	 */
	currentStatus: SidecarStatus = "asleep";
	/** Whether a child process is running (a failed health check reports `error` over a live one). */
	processAlive = false;
	/** Stock's settle predicate as `get_state` reports it. */
	settled = true;
	slept = 0;
	/** The `data` the next commands of a type answer with (a restore's outcome); default `{ cancelled: false }`. */
	answers: Partial<Record<string, unknown>> = {};
	readonly rpcClient = {
		command: async (command: RpcCommand): Promise<RpcResponse> => {
			if (command.type === "set_subagent_subscription") this.subagentLevels.push(command.level);
			else this.rpcCommands.push(command);
			const data =
				command.type === "get_state"
					? { isSettled: this.settled, isStreaming: false }
					: (this.answers[command.type] ?? { cancelled: false });
			return { type: "response", command: command.type, success: true, data };
		},
	};
	sleep(): void {
		this.slept++;
		this.emitStatus("asleep");
	}
	start(): void {
		this.started = true;
		if (this.currentStatus === "asleep") this.emitStatus("starting");
	}
	restart(cwd?: string, sessionPath?: string): void {
		this.restartArgs.push({ cwd, sessionPath });
		if (this.currentStatus === "asleep") this.emitStatus("starting");
	}
	async reloadExtensions(plan: { reload: boolean; reconnect: string[] }): Promise<void> {
		this.reloads.push(plan);
	}
	kill(): void {}
	dispose(): void {
		this.disposed = true;
		this.removeAllListeners();
	}
	sendSideChannel(frame: object): Promise<void> | undefined {
		if (this.sideChannelError) throw this.sideChannelError;
		if (this.sideChannelRejection) return Promise.reject(this.sideChannelRejection);
		this.sentFrames.push(frame);
	}
	emitStatus(status: SidecarStatus): void {
		this.currentStatus = status;
		this.emit("status", { status, cwd: this.cwd });
	}
	/** True while a paired host's tab reports its link (see RemoteSidecar), not its omp. */
	statusFromLink = false;
	emitLinkStatus(status: SidecarStatus): void {
		this.statusFromLink = true;
		this.emitStatus(status);
		this.statusFromLink = false;
	}
	emitSessionInfo(frame: Omit<SessionInfoUpdateFrame, "type">): void {
		this.emit("sessionInfoUpdate", { type: "session_info_update", ...frame });
	}
	emitAgentEvents(types: string[]): void {
		this.emit(
			"events",
			types.map(type => ({ type })),
		);
	}
	emitExtensionUi(id: string): void {
		this.emit("extensionUi", {
			type: "extension_ui_request",
			id,
			method: "confirm",
			title: "Proceed?",
			message: "ok?",
		});
	}
	emitEditorText(id: string): void {
		this.emit("extensionUi", {
			type: "extension_ui_request",
			id,
			method: "set_editor_text",
			text: "restore me",
			prepend: true,
		});
	}
	emitHostToolCall(id: string): void {
		this.emit("hostToolCall", { type: "host_tool_call", id, name: "gui_tool", args: {} });
	}
	emitHostUriRequest(id: string): void {
		this.emit("hostUriRequest", { type: "host_uri_request", id, operation: "read", url: "https://example.com" });
	}
	emitUiRequest(request: Record<string, unknown>): void {
		this.emit("extensionUi", { type: "extension_ui_request", ...request });
	}
	emitSessionIdentity(identity: SidecarSessionIdentity): void {
		this.emit("session", identity);
	}
	emitEvents(events: Array<Record<string, unknown>>): void {
		this.emit("events", events);
	}
	/** Gates installed with setStartGate, and whether start() had run by then. */
	gates: Array<{ gate: SidecarStartGate; afterStart: boolean }> = [];
	setStartGate(gate: SidecarStartGate): void {
		this.gates.push({ gate, afterStart: this.started });
	}
	readonly exited = Promise.withResolvers<void>();
	whenExited(): Promise<void> {
		return this.exited.promise;
	}
}

interface FakeWindow {
	win: ClientWindow & { listenerCount(event: "closed"): number };
	sent: Array<{ channel: string; data: unknown }>;
	close(): void;
	sentTo(channel: string): Array<{ channel: string; data: unknown }>;
}

/** Minimal window: captured sends + a triggerable "closed". Like Electron's, a destroyed one's webContents throws. */
function fakeWindow(id: number): FakeWindow {
	const emitter = new EventEmitter();
	const sent: Array<{ channel: string; data: unknown }> = [];
	let destroyed = false;
	const contents = {
		id,
		send: (channel: string, data: unknown) => {
			sent.push({ channel, data });
		},
	};
	const win = {
		get webContents() {
			if (destroyed) throw new TypeError("Object has been destroyed");
			return contents;
		},
		isDestroyed: () => destroyed,
		once: (event: "closed", listener: () => void) => emitter.once(event, listener),
		removeListener: (event: "closed", listener: () => void) => emitter.removeListener(event, listener),
		listenerCount: (event: "closed") => emitter.listenerCount(event),
	};
	return {
		win,
		sent,
		close: () => {
			destroyed = true;
			emitter.emit("closed");
		},
		sentTo: channel => sent.filter(entry => entry.channel === channel),
	};
}

function fakePool(): { pool: SidecarPool; sidecars: FakeSidecar[] } {
	const sidecars: FakeSidecar[] = [];
	const pool = new SidecarPool(cwd => {
		const sidecar = new FakeSidecar(cwd);
		sidecars.push(sidecar);
		return sidecar as unknown as SidecarLike;
	});
	return { pool, sidecars };
}

function closeTurn(pool: SidecarPool, win: ClientWindow, tabId: string) {
	const turn = pool.tabsForWindow(win).find(tab => tab.tabId === tabId)?.closeTurn;
	if (!turn) throw new Error(`No close turn for ${tabId}`);
	return turn;
}

describe("local Bots tab acquisition", () => {
	function setup() {
		const launches: Array<BotChatSpawn | undefined> = [];
		const pool = new SidecarPool((cwd, _kind, _fresh, _device, _tab, _web, botChat) => {
			launches.push(botChat);
			return Object.assign(new FakeSidecar(cwd), {
				currentBotChatId: async () => botChat?.botChatId ?? null,
			}) as unknown as SidecarLike;
		});
		const resolve = vi.fn(async (botId: string, sessionPath: string | null) => {
			if (botId !== "bot" || sessionPath === "/foreign") throw new Error("Not a member");
			return { botId: sessionPath === "/legacy" ? null : botId, cwd: "/bot", sessionPath, botChatPort: 123 };
		});
		const ownedElsewhere = vi.fn(async (_path: string) => false);
		const hosted = vi.fn((_path: string) => false);
		const open = localBotChatOpener({
			pool,
			resolve,
			hosted,
			ownedElsewhere,
			legacy: async (win, cwd, path) => (pool.acquire(cwd, win, "legacy", path) ? { tabId: "legacy" } : null),
		});
		const api = (win: ClientWindow) =>
			createOmpApi({
				invoke: <T>(channel: string, payload: unknown) => {
					expect(channel).toBe(IPC_COMMANDS.OPEN_BOT_CHAT);
					return open(win, payload) as Promise<T>;
				},
				on: () => () => {},
				send: () => {},
			}).tabs;
		return { pool, open, api, resolve, hosted, ownedElsewhere, launches };
	}

	it("joins simultaneous New chat requests across windows; only the new local manager receives the grant", async () => {
		const { pool, api, launches } = setup();
		const a = fakeWindow(1).win;
		const b = fakeWindow(2).win;
		const [first, other] = await Promise.all([api(a).openBotChat("bot", null), api(b).openBotChat("bot", null)]);
		expect(first).toEqual({ tabId: expect.any(String), cwd: "/bot" });
		expect(other).toMatchObject({ tabId: first?.tabId, attached: true });
		expect(pool.tabsForWindow(b).map(tab => tab.tabId)).toContain(first?.tabId);
		expect(launches).toEqual([{ botChatId: "bot", botChatPort: 123 }]);
		if (!first?.tabId) throw new Error("No new tab");
		pool.noteSessionFile(first.tabId, "/home");
		expect(await api(b).openBotChat("bot", "/home")).toMatchObject({ tabId: first?.tabId });
		expect(await api(a).openBotChat("bot", "/home")).toMatchObject({ tabId: first.tabId });
		expect(pool.acquire("/bot", a, "ordinary", "/home")).toBeNull();
		expect(launches).toHaveLength(1);
	});

	it("returns same-window owned focus without promoting an ordinary local tab, and refuses another window as occupied before probing stock", async () => {
		const { pool, api, ownedElsewhere, launches } = setup();
		const win = fakeWindow(1).win;
		const other = fakeWindow(2).win;
		pool.acquire("/bot", win, "ordinary", "/home");
		// Same window: never promotes or launches a bot lane, and lets the window focus its own tab cleanly.
		expect(await api(win).openBotChat("bot", "/home")).toEqual({
			tabId: null,
			ownerTabId: "ordinary",
			ownerWinId: win.webContents.id,
			refusal: "owned",
		});
		// Different window: preserves cross-window refusal.
		expect(await api(other).openBotChat("bot", "/home")).toEqual({ tabId: null, refusal: "bot-chat-occupied" });
		expect(ownedElsewhere).not.toHaveBeenCalled();
		expect(pool.sessionOwner("/home")?.tabId).toBe("ordinary");
		expect(launches).toEqual([undefined]);
	});

	it("does not let a nested regular open attach before the bot acquire has registered its file", async () => {
		const { pool, api, launches } = setup();
		const win = fakeWindow(1).win;
		let nested: SidecarLike | null | undefined;
		pool.onAcquire = () => {
			pool.onAcquire = null;
			nested = pool.acquire("/bot", win, "nested", "/home");
		};
		const opened = await api(win).openBotChat("bot", "/home");
		expect(nested).toBeNull();
		expect(pool.sessionOwner("/home")?.tabId).toBe(opened?.tabId);
		expect(launches).toHaveLength(1);
	});

	it("reopens only a validated unoccupied path; a legacy read never carries bot provenance", async () => {
		const { api, pool, launches } = setup();
		const win = fakeWindow(1).win;
		expect(await api(win).openBotChat("bot", "/legacy")).toEqual({ tabId: "legacy" });
		const result = await api(win).openBotChat("bot", "/home");
		expect(result?.tabId).toBeTruthy();
		expect(pool.sessionOwner("/home")?.tabId).toBe(result?.tabId);
		expect(launches).toEqual([undefined, { botChatId: "bot", botChatPort: 123, botChatSessionPath: "/home" }]);
	});

	it("never promotes a regular tab that acquired the file during the lease probe", async () => {
		const { pool, api, ownedElsewhere, launches } = setup();
		const win = fakeWindow(1).win;
		const other = fakeWindow(2).win;
		ownedElsewhere.mockImplementationOnce(async path => {
			pool.acquire("/bot", other, "ordinary-other", path);
			return false;
		});
		expect(await api(win).openBotChat("bot", "/home")).toEqual({ tabId: null, refusal: "bot-chat-occupied" });
		expect(pool.sessionOwner("/home")?.tabId).toBe("ordinary-other");
		expect(launches).toEqual([undefined]);

		// Same window racing in during the lease probe also never promotes, and returns same-window owned focus.
		const otherSidecar = pool.sidecarOf("ordinary-other") as unknown as FakeSidecar;
		expect(pool.releaseTab("ordinary-other")).toBe(true);
		otherSidecar.exited.resolve();
		ownedElsewhere.mockImplementationOnce(async path => {
			pool.acquire("/bot", win, "ordinary-same", path);
			return false;
		});
		expect(await api(win).openBotChat("bot", "/home")).toEqual({
			tabId: null,
			ownerTabId: "ordinary-same",
			ownerWinId: win.webContents.id,
			refusal: "owned",
		});
		expect(pool.sessionOwner("/home")?.tabId).toBe("ordinary-same");
		expect(launches).toEqual([undefined, undefined]);
	});

	it("rejects web, caller launch options, nonmembers, hosted writers and unknown or held leases", async () => {
		const { open, api, resolve, hosted, ownedElsewhere, launches } = setup();
		const win = fakeWindow(1).win;
		expect(await api(fakeWindow(-1).win).openBotChat("bot", null)).toBeNull();
		expect(await open(win, { botId: "bot", sessionPath: null, botChatPort: 123 })).toBeNull();
		expect(resolve).not.toHaveBeenCalled();
		await expect(api(win).openBotChat("bot", "/foreign")).rejects.toThrow();
		hosted.mockReturnValueOnce(true);
		ownedElsewhere
			.mockResolvedValueOnce(false)
			.mockRejectedValueOnce(new Error("Unknown"))
			.mockResolvedValueOnce(true);
		for (let i = 0; i < 3; i++)
			expect(await api(win).openBotChat("bot", "/home")).toEqual({ tabId: null, refusal: "bot-chat-occupied" });
		expect(launches).toEqual([]);
	});

	it("waits for a just-closed tab's exiting omp before probing stock's lease so reopen never falsely reports occupied", async () => {
		const { pool, api, ownedElsewhere } = setup();
		const win = fakeWindow(1).win;
		const first = await api(win).openBotChat("bot", "/home");
		if (!first?.tabId) throw new Error("Expected first bot tab");
		const firstSidecar = pool.sidecarOf(first.tabId) as unknown as FakeSidecar;
		expect(pool.releaseTab(first.tabId)).toBe(true);
		expect(pool.sessionOwner("/home")).toBeNull();

		ownedElsewhere.mockClear();
		let leaseHeld = true;
		ownedElsewhere.mockImplementation(async () => leaseHeld);
		const reopening = api(win).openBotChat("bot", "/home");
		// While the closed tab's omp is still exiting, openBotChat waits before probing stock.
		await Promise.resolve();
		await Promise.resolve();
		expect(ownedElsewhere).not.toHaveBeenCalled();

		leaseHeld = false;
		firstSidecar.exited.resolve();
		const reopened = await reopening;
		expect(reopened).toEqual({ tabId: expect.any(String), cwd: "/bot" });
		expect(reopened?.tabId).not.toBe(first.tabId);
		expect(ownedElsewhere).toHaveBeenCalledTimes(1);
	});

	it("replaces a dormant asleep tab in the same window with a fresh dedicated bot chat instead of reporting occupied", async () => {
		const { pool, api, ownedElsewhere, launches } = setup();
		const win = fakeWindow(1).win;
		// Restored deferred tab (deferStart = true -> status stays "asleep", no live process).
		pool.acquire("/bot", win, "restored", "/home", "agent", undefined, false, false, true);
		const restored = pool.sidecarOf("restored") as unknown as FakeSidecar;
		expect(restored.status).toBe("asleep");
		expect(pool.sessionOwnerIsLive("/home")).toBe(false);
		// A real asleep SidecarManager has no running omp process, so whenExited() resolves immediately.
		restored.exited.resolve();

		const opened = await api(win).openBotChat("bot", "/home");
		expect(opened).toEqual({ tabId: expect.any(String), cwd: "/bot" });
		expect(opened?.tabId).not.toBe("restored");
		expect(pool.sidecarOf("restored")).toBeNull();
		expect(pool.sessionOwner("/home")?.tabId).toBe(opened?.tabId);
		expect(ownedElsewhere).toHaveBeenCalledWith("/home");
		expect(launches).toEqual([undefined, { botChatId: "bot", botChatPort: 123, botChatSessionPath: "/home" }]);
	});

	it("checks the external lease before replacing a dormant asleep tab so an external owner never destroys it", async () => {
		const { pool, api, ownedElsewhere, launches } = setup();
		const win = fakeWindow(1).win;
		pool.acquire("/bot", win, "restored", "/home", "agent", undefined, false, false, true);
		expect(pool.sidecarOf("restored")?.status).toBe("asleep");

		ownedElsewhere.mockResolvedValueOnce(true);
		expect(await api(win).openBotChat("bot", "/home")).toEqual({ tabId: null, refusal: "bot-chat-occupied" });
		// The dormant tab stays intact because the external lease check failed first.
		expect(pool.sidecarOf("restored")).not.toBeNull();
		expect(pool.sessionOwner("/home")?.tabId).toBe("restored");
		expect(launches).toEqual([undefined]);
	});

	it("bounds whenSessionExited, propagates early rejections, and never leaks unhandled rejections after timeout", async () => {
		const { pool } = setup();
		const win = fakeWindow(1).win;
		pool.acquire("/bot", win, "wedged", "/home");
		const wedgedSidecar = pool.sidecarOf("wedged") as unknown as FakeSidecar;
		expect(pool.releaseTab("wedged")).toBe(true);
		// Bounded timeout settles promptly; a late rejection after timeout must NOT trigger unhandledRejection.
		const unhandled: unknown[] = [];
		const onUnhandled = (reason: unknown) => unhandled.push(reason);
		process.on("unhandledRejection", onUnhandled);
		try {
			const started = Date.now();
			await pool.whenSessionExited("/home", undefined, 30);
			expect(Date.now() - started).toBeLessThan(1_000);
			wedgedSidecar.exited.reject(new Error("late exit error"));
			await new Promise(resolve => setTimeout(resolve, 20));
			expect(unhandled).toEqual([]);

			// An early rejection before the timeout propagates truthfully instead of being swallowed.
			pool.acquire("/bot", win, "failing", "/home");
			const failingSidecar = pool.sidecarOf("failing") as unknown as FakeSidecar;
			expect(pool.releaseTab("failing")).toBe(true);
			const waiting = pool.whenSessionExited("/home", undefined, 1_000);
			failingSidecar.exited.reject(new Error("exit boom"));
			await expect(waiting).rejects.toThrow("exit boom");
			expect(unhandled).toEqual([]);
		} finally {
			process.off("unhandledRejection", onUnhandled);
		}
	});

	it("closeSessionTab waits for an already-closed canonical tab's exiting promise when called with a symlink alias", async () => {
		const base = fs.mkdtempSync(path.join(os.tmpdir(), "momo-pool-exit-alias-"));
		const realDir = path.join(base, "real");
		const aliasDir = path.join(base, "alias");
		fs.mkdirSync(realDir, { recursive: true });
		fs.symlinkSync(realDir, aliasDir, "dir");
		const realFile = path.join(realDir, "exiting.jsonl");
		fs.writeFileSync(realFile, "{}\n");
		const canonicalFile = fs.realpathSync.native(realFile);
		const aliasFile = path.join(aliasDir, "exiting.jsonl");
		try {
			const { pool } = setup();
			const win = fakeWindow(1).win;
			pool.acquire(realDir, win, "exiting-tab", canonicalFile);
			const sidecar = pool.sidecarOf("exiting-tab") as unknown as FakeSidecar;
			expect(pool.releaseTab("exiting-tab")).toBe(true);
			expect(pool.sessionOwner(canonicalFile)).toBeNull();

			let settled = false;
			const closing = pool.closeSessionTab(aliasFile).then(result => {
				settled = true;
				return result;
			});
			await new Promise(resolve => setTimeout(resolve, 25));
			expect(settled).toBe(false);
			sidecar.exited.resolve();
			expect(await closing).toBe(true);
			expect(settled).toBe(true);
		} finally {
			fs.rmSync(base, { recursive: true, force: true });
		}
	});

	it("rejects releaseTab atomically when rejectIfBusy is true while a turn or compaction is active", () => {
		const { pool } = setup();
		const win = fakeWindow(1).win;
		pool.acquire("/bot", win, "busy-tab", "/home");
		const sidecar = pool.sidecarOf("busy-tab") as unknown as FakeSidecar;

		// Active turn -> rejected atomically, tab stays owned.
		sidecar.emit("events", [{ type: "agent_start" }]);
		expect(pool.releaseTab("busy-tab", undefined, undefined, true)).toBe(false);
		expect(pool.sidecarOf("busy-tab")).toBe(sidecar);
		expect(pool.sessionOwner("/home")?.tabId).toBe("busy-tab");

		// Active compaction after turn end -> still rejected atomically.
		sidecar.emit("events", [
			{ type: "agent_end", messages: [], isTerminal: true },
			{ type: "auto_compaction_start" },
		]);
		expect(pool.releaseTab("busy-tab", undefined, undefined, true)).toBe(false);
		expect(pool.sidecarOf("busy-tab")).toBe(sidecar);

		// Once idle -> release succeeds.
		sidecar.emit("events", [{ type: "auto_compaction_end" }]);
		expect(pool.releaseTab("busy-tab", undefined, undefined, true)).toBe(true);
		expect(pool.sidecarOf("busy-tab")).toBeNull();
	});
});

describe("SidecarPool session kind", () => {
	it("threads the spawn kind through the factory into TAB_STATUS payloads", () => {
		const kinds: Array<"agent" | "chat" | undefined> = [];
		const sidecars: FakeSidecar[] = [];
		const pool = new SidecarPool((cwd, kind) => {
			kinds.push(kind);
			const sidecar = new FakeSidecar(cwd);
			sidecars.push(sidecar);
			return sidecar as unknown as SidecarLike;
		});
		const fw = fakeWindow(1);

		pool.acquire("/a", fw.win, "tab-agent");
		pool.acquire("/b", fw.win, "tab-chat", undefined, "chat");
		// acquire defaults the kind to "agent" — the factory always sees a defined value.
		expect(kinds).toEqual(["agent", "chat"]);

		const [, chatSidecar] = sidecars;
		fw.sent.length = 0;
		chatSidecar?.emitStatus("ready");
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).map(s => s.data)).toEqual([
			{
				kind: "chat",
				tabId: "tab-chat",
				cwd: "/b",
				status: "ready",
				placeholder: false,
				closeTurn: { pool: expect.any(Number), entry: expect.any(Number), turn: 0 },
				unstarted: true,
				sessionPath: null,
			},
		]);

		// GET_TABS exposes the immutable kind for every tab.
		expect(pool.tabsForWindow(fw.win).map(tab => tab.kind)).toEqual(["agent", "chat"]);
	});
});

describe.skipIf(process.platform === "win32")("SidecarPool cwd spelling", () => {
	it("spawns every tab on the resolved path, so a symlinked spelling can't split a project", () => {
		const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "momo-cwd-")));
		try {
			const real = path.join(root, "project");
			const link = path.join(root, "link");
			fs.mkdirSync(real);
			fs.symlinkSync(real, link);
			const { pool } = fakePool();
			const fw = fakeWindow(1);

			pool.acquire(link, fw.win, "tab-link");
			pool.acquire(real, fw.win, "tab-real");
			pool.acquire("/no/such/dir", fw.win, "tab-missing");

			expect(pool.tabsForWindow(fw.win).map(tab => tab.cwd)).toEqual([real, real, "/no/such/dir"]);
		} finally {
			fs.rmSync(root, { recursive: true, force: true });
		}
	});
});

describe("SidecarPool and a worktree being removed", () => {
	it("refuses a tab in a worktree a removal holds, and opens it once the removal ended", async () => {
		const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "momo-removal-")));
		try {
			const worktree = path.join(root, "gui-a");
			fs.mkdirSync(path.join(worktree, "src"), { recursive: true });
			const { pool } = fakePool();
			const fw = fakeWindow(1);
			let release: () => void = () => undefined;
			// The removal checked the open sessions and claimed the folder; git is still deleting it.
			const removal = withRemovalClaim(
				worktree,
				() => pool.workspaceDirs(),
				() => new Promise<void>(resolve => (release = resolve)),
			);
			expect(pool.acquire(worktree, fw.win, "tab-in")).toBeNull();
			expect(pool.acquire(path.join(worktree, "src"), fw.win, "tab-deep")).toBeNull();
			expect(pool.acquire(root, fw.win, "tab-beside")).not.toBeNull();
			release();
			await removal;
			expect(pool.acquire(worktree, fw.win, "tab-after")).not.toBeNull();
			// The other order: a tab is open there, so a removal is refused before git runs.
			await expect(
				withRemovalClaim(
					worktree,
					() => pool.workspaceDirs(),
					async () => "removed",
				),
			).rejects.toMatchObject({
				code: "in_use",
			});
		} finally {
			fs.rmSync(root, { recursive: true, force: true });
		}
	});
});

describe("SidecarPool tabs", () => {
	it("binds two tabs to one window; the first is active", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		const a = pool.acquire("/a", fw.win, "tab-a");
		const b = pool.acquire("/b", fw.win, "tab-b");

		expect(a).not.toBeNull();
		expect(b).not.toBeNull();
		expect(pool.size).toBe(2);
		expect(sidecars.map(s => s.started)).toEqual([true, true]);
		expect(pool.sidecarForWindow(fw.win)).toBe(a);
		expect(pool.sidecarForTab(fw.win, "tab-b")).toBe(b);
		expect(pool.sidecarForTab(fw.win, "nope")).toBeNull();
		expect(pool.activeTabForWindow(fw.win)).toBe("tab-a");
		expect(pool.tabsForWindow(fw.win)).toEqual([
			{
				kind: "agent",
				tabId: "tab-a",
				cwd: "/a",
				status: "starting",
				active: true,
				visible: true,
				placeholder: false,
				closeTurn: { pool: expect.any(Number), entry: expect.any(Number), turn: 0 },
				unstarted: true,
				sessionPath: null,
			},
			{
				kind: "agent",
				tabId: "tab-b",
				cwd: "/b",
				status: "starting",
				placeholder: false,
				closeTurn: { pool: expect.any(Number), entry: expect.any(Number), turn: 0 },
				unstarted: true,
				sessionPath: null,
			},
		]);
	});

	it("mints a snowflake tabId when none is given", () => {
		const { pool } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win);
		const tabs = pool.tabsForWindow(fw.win);
		expect(tabs[0]?.tabId).toMatch(/^[0-9a-f]{16}$/);
	});

	it("resumes a session on first start when sessionPath is given", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		const sidecar = pool.acquire("/a", fw.win, "tab-a", "/sessions/s.jsonl");
		expect(sidecar).not.toBeNull();
		expect(sidecars[0]?.started).toBe(false);
		expect(sidecars[0]?.restartArgs).toEqual([{ cwd: undefined, sessionPath: "/sessions/s.jsonl" }]);
		expect(pool.tabsForWindow(fw.win)[0]?.sessionPath).toBe("/sessions/s.jsonl");
	});

	it("forwards full channels only from the active tab, TAB_STATUS from every tab", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		const [a, b] = sidecars;
		fw.sent.length = 0;

		a?.emitAgentEvents(["agent_start"]);
		b?.emitAgentEvents(["agent_start"]);
		// Only the active tab's batch reaches the full channel…
		expect(fw.sentTo(IPC_EVENTS.EVENTS_BATCH).map(entry => entry.data)).toEqual([
			{ tabId: "tab-a", payload: [{ type: "agent_start" }] },
		]);
		// …but both tabs pushed TAB_STATUS for their running transition.
		const statuses = fw.sentTo(IPC_EVENTS.TAB_STATUS).map(s => s.data as IpcTabStatusPayload);
		expect(statuses).toEqual([
			{ kind: "agent", tabId: "tab-a", cwd: "/a", status: "starting", placeholder: false, sessionPath: null },
			{ kind: "agent", tabId: "tab-b", cwd: "/b", status: "starting", placeholder: false, sessionPath: null },
		]);

		// Connection status is forwarded on the full channel for the active tab only.
		a?.emitStatus("ready");
		b?.emitStatus("ready");
		expect(fw.sentTo(IPC_EVENTS.SIDECAR_STATUS)).toHaveLength(1);
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS)).toHaveLength(4);

		// Background sidecar emits nothing on the remaining full channels.
		b?.emit("subagentFrame", { type: "subagent_progress" });
		b?.emit("promptResult", { type: "prompt_result" });
		expect(fw.sentTo(IPC_EVENTS.SUBAGENT_FRAMES)).toHaveLength(0);
		expect(fw.sentTo(IPC_EVENTS.PROMPT_RESULT)).toHaveLength(0);
		a?.emit("promptResult", { type: "prompt_result" });
		expect(fw.sentTo(IPC_EVENTS.PROMPT_RESULT).map(entry => entry.data)).toEqual([
			{ tabId: "tab-a", payload: { type: "prompt_result" } },
		]);
	});

	it("sends a shown tab the batch that starts or ends its run before the status it changes", () => {
		// A window reads the run's end from TAB_STATUS (`isStreaming`); the batch holding agent_end and its committed
		// messages must already be there, or a reader of "the run's last reply" (the voice call) finds none.
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		const [a] = sidecars;
		a?.emitStatus("ready");
		fw.sent.length = 0;
		a?.emitAgentEvents(["agent_start"]);
		a?.emitAgentEvents(["agent_end"]);
		expect(
			fw.sent
				.filter(entry => entry.channel === IPC_EVENTS.EVENTS_BATCH || entry.channel === IPC_EVENTS.TAB_STATUS)
				.map(entry =>
					entry.channel === IPC_EVENTS.TAB_STATUS
						? (entry.data as IpcTabStatusPayload).status
						: (entry.data as { payload: Array<{ type: string }> }).payload[0]?.type,
				),
		).toEqual(["agent_start", "running", "agent_end", "ready"]);
	});

	it("keeps a hidden tab's event stream home, and sends a shown tab's subagent frames on the full channel", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		const [a, b] = sidecars;
		fw.sent.length = 0;

		const update = {
			type: "message_update",
			message: { role: "assistant", timestamp: 5, content: [{ type: "text", text: "a" }] },
			assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "a" },
		};
		const started = { type: "subagent_lifecycle", payload: { id: "sa-1", status: "started" } };
		b?.emitEvents([update, { type: "agent_end" }]);
		expect(fw.sentTo(IPC_EVENTS.EVENTS_BATCH)).toEqual([]);

		// Shown, B's full channel carries them.
		expect(pool.setActiveTab(fw.win, "tab-b")).toBe(true);
		fw.sent.length = 0;
		b?.emit("subagentFrame", started);
		b?.emitEvents([update]);
		// Batched per frame; an agent-event batch sends the frames that came before it first.
		expect(fw.sent.map(entry => entry.channel)).toEqual([IPC_EVENTS.SUBAGENT_FRAMES, IPC_EVENTS.EVENTS_BATCH]);
		expect(fw.sentTo(IPC_EVENTS.EVENTS_BATCH).map(entry => entry.data)).toEqual([
			{ tabId: "tab-b", payload: [update] },
		]);
		expect(fw.sentTo(IPC_EVENTS.SUBAGENT_FRAMES).map(entry => entry.data)).toEqual([
			{ tabId: "tab-b", payload: [started] },
		]);
		// A response leaves after the frames batched before it, agent events or not.
		fw.sent.length = 0;
		b?.emit("subagentFrame", started);
		expect(fw.sentTo(IPC_EVENTS.SUBAGENT_FRAMES)).toHaveLength(0);
		b?.emit("beforeResponse");
		expect(fw.sentTo(IPC_EVENTS.SUBAGENT_FRAMES).map(entry => entry.data)).toEqual([
			{ tabId: "tab-b", payload: [started] },
		]);
		// And A, now hidden, keeps its event stream home too.
		fw.sent.length = 0;
		a?.emitEvents([update]);
		expect(fw.sentTo(IPC_EVENTS.EVENTS_BATCH)).toEqual([]);
	});

	it("synthesizes running/ready per tab from the agent event stream", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		const [a, b] = sidecars;
		a?.emitStatus("ready");
		b?.emitStatus("ready");
		fw.sent.length = 0;

		// Background tab starts a run: TAB_STATUS reports running without any
		// full-channel leak.
		b?.emitAgentEvents(["agent_start"]);
		expect(fw.sentTo(IPC_EVENTS.EVENTS_BATCH)).toHaveLength(0);
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).map(s => s.data)).toEqual([
			{
				kind: "agent",
				tabId: "tab-b",
				cwd: "/b",
				status: "running",
				placeholder: false,
				sessionPath: null,
				runningSince: expect.any(Number),
			},
		]);
		expect(pool.tabsForWindow(fw.win)).toEqual([
			{
				kind: "agent",
				tabId: "tab-a",
				cwd: "/a",
				status: "ready",
				active: true,
				visible: true,
				placeholder: false,
				closeTurn: { pool: expect.any(Number), entry: expect.any(Number), turn: 0 },
				unstarted: true,
				sessionPath: null,
			},
			{
				kind: "agent",
				tabId: "tab-b",
				cwd: "/b",
				status: "running",
				placeholder: false,
				sessionPath: null,
				runningSince: expect.any(Number),
			},
		]);

		// Run settles → ready (the renderer's unreadDone signal for background tabs).
		fw.sent.length = 0;
		b?.emitAgentEvents(["agent_end"]);
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).map(s => s.data)).toEqual([
			{
				kind: "agent",
				tabId: "tab-b",
				cwd: "/b",
				status: "ready",
				placeholder: false,
				closeTurn: { pool: expect.any(Number), entry: expect.any(Number), turn: expect.any(Number) },
				sessionPath: null,
				lastRun: { id: expect.any(Number), stopReason: "stop" },
			},
		]);

		// A restart mid-run clears the flag: no stale "running" after recovery.
		fw.sent.length = 0;
		b?.emitAgentEvents(["agent_start"]);
		b?.emitStatus("restarting");
		b?.emitStatus("ready");
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).map(s => (s.data as IpcTabStatusPayload).status)).toEqual([
			"running",
			"restarting",
			"ready",
		]);
		expect(pool.tabsForWindow(fw.win)[1]?.status).toBe("ready");
	});

	it("keeps a tab running until upstream background work settles", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		const sidecar = sidecars[0];
		sidecar?.emitStatus("ready");
		fw.sent.length = 0;

		sidecar?.emit("promptResult", {
			type: "prompt_result",
			agentInvoked: true,
			status: "completed",
			sessionSettled: false,
		});
		// EventBatcher can deliver agent_end after prompt_result; it must not
		// clear the running state while the session still awaits settlement.
		sidecar?.emitAgentEvents(["agent_start", "agent_end"]);
		expect((pool.tabsForWindow(fw.win)[0] as IpcTabStatusPayload).status).toBe("running");

		sidecar?.emit("sessionSettled", { type: "session_settled" });
		expect((pool.tabsForWindow(fw.win)[0] as IpcTabStatusPayload).status).toBe("ready");
	});

	it("tells a turn from background work that keeps the session unsettled after it, in every push", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		const sidecar = sidecars[0];
		sidecar?.emitStatus("ready");
		fw.sent.length = 0;
		const pushed = () =>
			fw.sentTo(IPC_EVENTS.TAB_STATUS).map(sent => {
				const payload = sent.data as IpcTabStatusPayload;
				return payload.settling ? `${payload.status}+settling` : payload.status;
			});
		const listed = () => pool.tabsForWindow(fw.win)[0] as IpcTabStatusPayload;

		sidecar?.emitAgentEvents(["agent_start"]);
		expect(listed().settling).toBeUndefined();
		// The turn ends having started a background subagent: stock says the session is not settled.
		sidecar?.emitAgentEvents(["agent_end"]);
		sidecar?.emit("promptResult", { type: "prompt_result", sessionSettled: false });
		expect(listed()).toMatchObject({ status: "running", settling: true });
		// Its result wakes the session: a turn runs in front again.
		sidecar?.emitAgentEvents(["agent_start"]);
		expect(listed().settling).toBeUndefined();
		// prompt_result first, then the batched turn (EventBatcher's order): background once the turn ended.
		sidecar?.emit("promptResult", { type: "prompt_result", sessionSettled: false });
		sidecar?.emitAgentEvents(["agent_end"]);
		expect(listed()).toMatchObject({ status: "running", settling: true });
		sidecar?.emit("sessionSettled", { type: "session_settled" });
		expect(listed().status).toBe("ready");
		expect(pushed()).toEqual(["running", "ready", "running+settling", "running", "running+settling", "ready"]);
	});

	it("stops the turn on a session for Stop and delete, in any window, and answers only once the run has ended", async () => {
		const { pool, sidecars } = fakePool();
		const other = fakeWindow(2);
		pool.acquire("/a", other.win, "tab-a", "/s/a.jsonl");
		const sidecar = sidecars[0];
		sidecar?.emitStatus("ready");
		// Nothing runs: nothing to stop.
		await pool.stopSession("/s/a.jsonl");
		expect(sidecar?.rpcCommands).toEqual([]);

		sidecar?.emitAgentEvents(["agent_start"]);
		let ended = false;
		const stopping = pool.stopSession("/s/a.jsonl").then(() => {
			ended = true;
		});
		await Promise.resolve();
		expect(sidecar?.rpcCommands).toEqual([{ type: "abort_and_restore_queue" }]);
		expect(ended).toBe(false);
		// Background work after the turn still counts as running (prompt_result first, then the batched turn).
		sidecar?.emit("promptResult", { type: "prompt_result", sessionSettled: false });
		sidecar?.emitAgentEvents(["agent_end"]);
		await Promise.resolve();
		expect(ended).toBe(false);
		sidecar?.emit("sessionSettled", { type: "session_settled" });
		await stopping;
		expect(pool.sessionRunning("/s/a.jsonl")).toBe(false);
	});

	it("re-wires forwarding on switch without duplicating listeners", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		const [a, b] = sidecars;
		// Full wiring (one `beforeResponse` listener among others) is on only for the shown tab, never twice.
		expect(a?.listenerCount("beforeResponse")).toBe(1);
		expect(b?.listenerCount("beforeResponse")).toBe(0);

		expect(pool.setActiveTab(fw.win, "tab-b")).toBe(true);
		expect(a?.listenerCount("beforeResponse")).toBe(0);
		expect(b?.listenerCount("beforeResponse")).toBe(1);

		fw.sent.length = 0;
		a?.emitAgentEvents(["agent_start"]);
		b?.emitAgentEvents(["agent_start"]);
		expect(fw.sentTo(IPC_EVENTS.EVENTS_BATCH)).toHaveLength(1);
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS)).toHaveLength(2);

		// Switching back re-arms A exactly once (one batch per emit, not two).
		expect(pool.setActiveTab(fw.win, "tab-a")).toBe(true);
		expect(a?.listenerCount("beforeResponse")).toBe(1);
		expect(b?.listenerCount("beforeResponse")).toBe(0);
		fw.sent.length = 0;
		a?.emitAgentEvents(["agent_end"]);
		expect(fw.sentTo(IPC_EVENTS.EVENTS_BATCH)).toHaveLength(1);

		// Re-setting the already-active tab is a no-op.
		expect(pool.setActiveTab(fw.win, "tab-a")).toBe(true);
		expect(a?.listenerCount("beforeResponse")).toBe(1);
		// Foreign/unknown tabs are refused.
		expect(pool.setActiveTab(fakeWindow(2).win, "tab-a")).toBe(false);
		expect(pool.setActiveTab(fw.win, "nope")).toBe(false);
	});

	it("forwards exactly two visible sessions and persists their split geometry", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		pool.acquire("/c", fw.win, "tab-c");
		const [a, b, c] = sidecars;

		expect(
			pool.setTabView(fw.win, "tab-b", ["tab-a", "tab-b"], {
				axis: "columns",
				first: { tabId: "tab-a" },
				second: { tabId: "tab-b" },
				ratio: 0.65,
			}),
		).toBe(true);
		expect([a, b, c].map(sidecar => sidecar?.listenerCount("beforeResponse"))).toEqual([1, 1, 0]);
		fw.sent.length = 0;
		a?.emitAgentEvents(["agent_start"]);
		b?.emitAgentEvents(["agent_start"]);
		c?.emitAgentEvents(["agent_start"]);
		expect(fw.sentTo(IPC_EVENTS.EVENTS_BATCH).map(entry => entry.data)).toEqual([
			{ tabId: "tab-a", payload: [{ type: "agent_start" }] },
			{ tabId: "tab-b", payload: [{ type: "agent_start" }] },
		]);
		expect(
			pool
				.tabsForWindow(fw.win)
				.filter(tab => tab.visible)
				.map(tab => tab.split),
		).toEqual([
			{ axis: "columns", first: { tabId: "tab-a" }, second: { tabId: "tab-b" }, ratio: 0.65 },
			{ axis: "columns", first: { tabId: "tab-a" }, second: { tabId: "tab-b" }, ratio: 0.65 },
		]);
		expect(pool.tabLayoutForWindow(fw.win)?.split).toEqual({
			axis: "columns",
			first: { tabId: "0" },
			second: { tabId: "1" },
			ratio: 0.65,
		});
		expect(pool.setTabView(fw.win, "tab-b", ["tab-a", "tab-b", "tab-c", "tab-d", "tab-e"])).toBe(false);

		expect(pool.releaseTab("tab-b")).toBe(true);
		expect(pool.activeTabForWindow(fw.win)).toBe("tab-a");
		expect(pool.tabLayoutForWindow(fw.win)?.split).toBeUndefined();
		expect(a?.listenerCount("beforeResponse")).toBe(1);
		expect(c?.listenerCount("beforeResponse")).toBe(0);
	});

	it("routes four visible streams and roundtrips a two-by-two layout", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		for (const id of ["a", "b", "c", "d", "e"]) pool.acquire(`/${id}`, fw.win, id);
		const split = {
			axis: "columns" as const,
			ratio: 0.5,
			first: { axis: "rows" as const, ratio: 0.6, first: { tabId: "a" }, second: { tabId: "b" } },
			second: { axis: "rows" as const, ratio: 0.4, first: { tabId: "c" }, second: { tabId: "d" } },
		};
		expect(pool.setTabView(fw.win, "c", ["a", "b", "c", "d"], split)).toBe(true);
		expect(sidecars.map(sidecar => sidecar.listenerCount("beforeResponse"))).toEqual([1, 1, 1, 1, 0]);
		const layout = pool.tabLayoutForWindow(fw.win);
		expect(layout?.split).toEqual({
			axis: "columns",
			ratio: 0.5,
			first: { axis: "rows", ratio: 0.6, first: { tabId: "0" }, second: { tabId: "1" } },
			second: { axis: "rows", ratio: 0.4, first: { tabId: "2" }, second: { tabId: "3" } },
		});
		const restored = fakePool();
		if (!layout) throw new Error("expected layout");
		expect(restored.pool.restoreLayout(fakeWindow(2).win, layout)).toBe(5);
		expect(restored.sidecars.filter(sidecar => sidecar.started)).toHaveLength(4);
	});

	it("remembers off-screen splits per window, persists them and drops released tabs", () => {
		const { pool } = fakePool();
		const fw = fakeWindow(1);
		for (const id of ["a", "b", "c", "d", "e"]) pool.acquire(`/${id}`, fw.win, id);
		const ab = { axis: "columns" as const, ratio: 0.3, first: { tabId: "a" }, second: { tabId: "b" } };
		const cd = { axis: "rows" as const, ratio: 0.6, first: { tabId: "c" }, second: { tabId: "d" } };
		expect(pool.setTabView(fw.win, "e", ["e"], undefined, [ab, cd])).toBe(true);
		expect(pool.tabsForWindow(fw.win).flatMap(tab => (tab.rememberedSplit ? [tab.tabId] : []))).toEqual(["a", "c"]);
		const layout = pool.tabLayoutForWindow(fw.win);
		expect(layout?.splits).toEqual([
			{ axis: "columns", ratio: 0.3, first: { tabId: "0" }, second: { tabId: "1" } },
			{ axis: "rows", ratio: 0.6, first: { tabId: "2" }, second: { tabId: "3" } },
		]);

		// A relaunch restores them under the new tab ids.
		const restored = fakePool();
		const restoredWindow = fakeWindow(2);
		if (!layout) throw new Error("expected layout");
		restored.pool.restoreLayout(restoredWindow.win, layout);
		expect(restored.pool.tabLayoutForWindow(restoredWindow.win)?.splits).toEqual(layout.splits);
		expect(restored.pool.tabLayoutForWindow(restoredWindow.win)?.split).toBeUndefined();

		// Another window knows nothing of them; a plain focus switch keeps them but never overlaps the screen.
		expect(fakePool().pool.tabsForWindow(fakeWindow(3).win)).toEqual([]);
		expect(pool.setActiveTab(fw.win, "c")).toBe(true);
		expect(pool.tabLayoutForWindow(fw.win)?.splits).toEqual([layout?.splits?.[0]]);
		// Releasing a member dissolves its split; a list sent with the view replaces the stored one.
		expect(pool.setTabView(fw.win, "e", ["e"], undefined, [cd])).toBe(true);
		expect(pool.releaseTab("d")).toBe(true);
		expect(pool.tabLayoutForWindow(fw.win)?.splits).toBeUndefined();
		expect(pool.setTabView(fw.win, "e", ["e"], undefined, [ab])).toBe(true);
		expect(pool.tabLayoutForWindow(fw.win)?.splits).toHaveLength(1);
		expect(pool.setTabView(fw.win, "e", ["e"], undefined, [])).toBe(true);
		expect(pool.tabLayoutForWindow(fw.win)?.splits).toBeUndefined();
	});

	it("caches session meta per tab and includes it in TAB_STATUS and GET_TABS", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		const [, b] = sidecars;
		fw.sent.length = 0;

		b?.emitSessionInfo({ title: "Fix flaky test", sessionId: "sess-1" });
		// Background session-info pushes a light snapshot and caches for later.
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).map(s => s.data)).toEqual([
			{
				kind: "agent",
				tabId: "tab-b",
				cwd: "/b",
				status: "starting",
				placeholder: false,
				closeTurn: { pool: expect.any(Number), entry: expect.any(Number), turn: 0 },
				unstarted: true,
				sessionPath: null,
				sessionId: "sess-1",
				title: "Fix flaky test",
			},
		]);
		// No full-channel forward from a background tab.
		expect(fw.sentTo(IPC_EVENTS.SESSION_INFO_UPDATE)).toHaveLength(0);
		expect(pool.tabsForWindow(fw.win)[1]).toEqual({
			kind: "agent",
			tabId: "tab-b",
			cwd: "/b",
			status: "starting",
			placeholder: false,
			closeTurn: { pool: expect.any(Number), entry: expect.any(Number), turn: 0 },
			unstarted: true,
			sessionPath: null,
			sessionId: "sess-1",
			title: "Fix flaky test",
		});

		// Subsequent status pushes keep carrying the cached meta.
		fw.sent.length = 0;
		b?.emitStatus("ready");
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).map(s => s.data)).toEqual([
			{
				kind: "agent",
				tabId: "tab-b",
				cwd: "/b",
				status: "ready",
				placeholder: false,
				closeTurn: { pool: expect.any(Number), entry: expect.any(Number), turn: 0 },
				unstarted: true,
				sessionPath: null,
				sessionId: "sess-1",
				title: "Fix flaky test",
			},
		]);
	});

	it("spawns only the tabs a restored layout shows, then wakes a sleeping tab on demand", () => {
		const sidecars: FakeSidecar[] = [];
		const pool = new SidecarPool(cwd => {
			const sidecar = new FakeSidecar(cwd);
			sidecars.push(sidecar);
			return sidecar as unknown as SidecarLike;
		});
		const fw = fakeWindow(1);
		pool.restoreLayout(fw.win, {
			version: 1,
			activeIndex: 2,
			tabs: [
				{ cwd: "/a", kind: "agent", sessionPath: "/sessions/a.jsonl" },
				{ cwd: "/b", kind: "agent" },
				{ cwd: "/c", kind: "agent" },
			],
		});

		// A sidecar holds ~200 MB of private memory, so a restored background tab
		// is an entry — not a process — until it is rendered.
		expect(sidecars.map(sidecar => sidecar.started)).toEqual([false, false, true]);
		expect(sidecars[0]?.restartArgs).toEqual([]);
		const tabs = pool.tabsForWindow(fw.win);
		expect(tabs.map(tab => tab.status)).toEqual(["asleep", "asleep", "starting"]);

		// Showing it spawns it, resuming the session its layout saved.
		const [sleeping] = tabs;
		fw.sent.length = 0;
		expect(pool.setActiveTab(fw.win, sleeping!.tabId)).toBe(true);
		expect(sidecars[0]?.restartArgs).toEqual([{ cwd: undefined, sessionPath: "/sessions/a.jsonl" }]);
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).map(entry => (entry.data as IpcTabStatusPayload).status)).toEqual([
			"starting",
		]);

		// Hiding and re-showing it does not spawn a second process.
		pool.setActiveTab(fw.win, tabs[1]!.tabId);
		pool.setActiveTab(fw.win, sleeping!.tabId);
		expect(sidecars[0]?.restartArgs).toHaveLength(1);
	});

	it("labels a sleeping tab with the title its session last had", () => {
		const pool = new SidecarPool(cwd => new FakeSidecar(cwd) as unknown as SidecarLike);
		const fw = fakeWindow(1);
		pool.restoreLayout(fw.win, {
			version: 1,
			activeIndex: 1,
			tabs: [
				{ cwd: "/a", kind: "agent", sessionPath: "/sessions/a.jsonl", title: "Fix races" },
				{ cwd: "/b", kind: "agent", title: "Audit report" },
			],
		});

		// With the process deferred, the saved title is the only thing the chip
		// can say besides the folder name — so it must survive the round trip.
		expect(pool.tabsForWindow(fw.win).map(tab => tab.title)).toEqual(["Fix races", "Audit report"]);
		expect(pool.tabLayoutForWindow(fw.win)?.tabs[0]).toEqual({
			cwd: "/a",
			kind: "agent",
			sessionPath: "/sessions/a.jsonl",
			title: "Fix races",
			formerIds: [pool.tabsForWindow(fw.win)[0]?.tabId],
		});
	});

	it("restores tab order, sessions, kinds, and the persisted active tab", () => {
		const factoryCalls: Array<{ cwd: string; kind: "agent" | "chat"; fresh: boolean }> = [];
		const sidecars: FakeSidecar[] = [];
		const pool = new SidecarPool((cwd, kind, fresh) => {
			factoryCalls.push({ cwd, kind, fresh });
			const sidecar = new FakeSidecar(cwd);
			sidecars.push(sidecar);
			return sidecar as unknown as SidecarLike;
		});
		const fw = fakeWindow(1);

		const restored = pool.restoreLayout(fw.win, {
			version: 1,
			activeIndex: 1,
			tabs: [
				{ cwd: "/agent", kind: "agent", sessionPath: "/sessions/a.jsonl" },
				{ cwd: "/chat", kind: "chat" },
			],
			split: { axis: "rows", first: { tabId: "0" }, second: { tabId: "1" }, ratio: 0.6 },
		});

		expect(restored).toBe(2);
		expect(factoryCalls).toEqual([
			{ cwd: "/agent", kind: "agent", fresh: false },
			{ cwd: "/chat", kind: "chat", fresh: true },
		]);
		expect(sidecars[0]?.restartArgs).toEqual([{ cwd: undefined, sessionPath: "/sessions/a.jsonl" }]);
		expect(sidecars[1]?.started).toBe(true);
		expect(pool.tabsForWindow(fw.win).map(tab => tab.active ?? false)).toEqual([false, true]);
		const restoredIds = pool.tabsForWindow(fw.win).map(tab => tab.tabId);
		expect(pool.tabsForWindow(fw.win).map(tab => tab.split)).toEqual(
			restoredIds.map(() => ({
				axis: "rows",
				first: { tabId: restoredIds[0] },
				second: { tabId: restoredIds[1] },
				ratio: 0.6,
			})),
		);
		expect(pool.tabLayoutForWindow(fw.win)).toEqual({
			version: 1,
			activeIndex: 1,
			tabs: [
				{ cwd: "/agent", kind: "agent", sessionPath: "/sessions/a.jsonl", formerIds: [restoredIds[0]] },
				{ cwd: "/chat", kind: "chat" },
			],
			split: { axis: "rows", first: { tabId: "0" }, second: { tabId: "1" }, ratio: 0.6 },
		});
	});

	it("publishes durable layout changes after tab, session, cwd, and active mutations", () => {
		const { pool } = fakePool();
		const fw = fakeWindow(1);
		const snapshots: Array<PersistedTabLayout | null> = [];
		pool.onWindowTabsChanged = (_win, layout) => snapshots.push(layout);

		pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
		pool.acquire("/b", fw.win, "tab-b", undefined, "chat");
		pool.setActiveTab(fw.win, "tab-b");
		pool.noteSessionFile("tab-b", "/sessions/b.jsonl");
		pool.adoptSessionCwd("tab-b", "/moved");

		expect(snapshots.at(-1)).toEqual({
			version: 1,
			activeIndex: 1,
			tabs: [
				{ cwd: "/a", kind: "agent", sessionPath: "/sessions/a.jsonl", formerIds: ["tab-a"] },
				{ cwd: "/moved", kind: "chat", sessionPath: "/sessions/b.jsonl", formerIds: ["tab-b"] },
			],
		});

		pool.releaseTab("tab-b");
		expect(snapshots.at(-1)).toEqual({
			version: 1,
			activeIndex: 0,
			tabs: [{ cwd: "/a", kind: "agent", sessionPath: "/sessions/a.jsonl", formerIds: ["tab-a"] }],
		});
	});

	it("marks only the untargeted startup tab as disposable and clears it on first run", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		const snapshots: Array<PersistedTabLayout | null> = [];
		pool.onWindowTabsChanged = (_win, layout) => snapshots.push(layout);

		pool.acquire("/neutral", fw.win, "tab-idle", undefined, "chat", undefined, true, true);
		expect(pool.tabsForWindow(fw.win)[0]).toMatchObject({ tabId: "tab-idle", placeholder: true });
		expect(pool.tabLayoutForWindow(fw.win)?.tabs[0]).toMatchObject({ placeholder: true });

		sidecars[0]?.emitAgentEvents(["agent_start"]);

		expect(pool.tabsForWindow(fw.win)[0]).toMatchObject({ tabId: "tab-idle", placeholder: false });
		expect(pool.tabLayoutForWindow(fw.win)?.tabs[0]).not.toHaveProperty("placeholder");
		expect(snapshots.at(-1)?.tabs[0]).not.toHaveProperty("placeholder");
	});

	it("marks a new session unstarted until it is written to, and again after new_session", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-new");
		pool.acquire("/a", fw.win, "tab-stored", "/sessions/a.jsonl");
		expect(pool.tabsForWindow(fw.win).map(tab => tab.unstarted)).toEqual([true, undefined]);

		sidecars[0]?.emitAgentEvents(["agent_start"]);
		expect(pool.tabsForWindow(fw.win)[0]).not.toHaveProperty("unstarted");

		fw.sent.length = 0;
		pool.noteUnstarted("tab-new", true);
		pool.noteUnstarted("tab-new", true);
		expect(pool.tabsForWindow(fw.win)[0]).toMatchObject({ unstarted: true });
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).map(s => s.data)).toEqual([
			expect.objectContaining({ tabId: "tab-new", unstarted: true }),
		]);

		// The person's first prompt or shell line lists it at once.
		pool.noteUnstarted("tab-new", false);
		expect(pool.tabsForWindow(fw.win)[0]).not.toHaveProperty("unstarted");
	});

	it("releases a tab: disposed, pool shrinks, active falls back to a sibling", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		const [a, b] = sidecars;

		// Closing the ACTIVE tab releases it and activates the remaining one.
		expect(pool.releaseTab("tab-a")).toBe(true);
		expect(a?.disposed).toBe(true);
		expect(pool.size).toBe(1);
		expect(pool.sidecarForWindow(fw.win)).toBe(b);
		expect(pool.activeTabForWindow(fw.win)).toBe("tab-b");
		expect(b?.listenerCount("beforeResponse")).toBe(1);

		// Unknown tab is a no-op; closing the last tab leaves the window tab-less.
		expect(pool.releaseTab("tab-a")).toBe(false);
		expect(pool.releaseTab("tab-b")).toBe(true);
		expect(b?.disposed).toBe(true);
		expect(pool.size).toBe(0);
		expect(pool.sidecarForWindow(fw.win)).toBeNull();
		expect(pool.activeTabForWindow(fw.win)).toBeNull();
		expect(pool.tabsForWindow(fw.win)).toEqual([]);
	});

	it("keeps a paired page's tab while a live connection names it dirty, checked in the step that removes it", async () => {
		const { pool, sidecars } = fakePool();
		const { win } = fakeWindow(1);
		pool.acquire("/a", win, "t1");
		const host = await TestRouterHost.open({
			registry: { invoke: vi.fn(), send: vi.fn() },
			devices: { get: () => undefined },
			windows: new WebWindows(() => {}),
			quota: { reserve: vi.fn(), record: vi.fn() },
			webChannels: {},
			features: () => ({ push: false, preview: false, upload: false, passkey: false }),
			blobs: new BlobStore(),
			uploads: { take: vi.fn() },
			toModelImage: async image => image,
		});
		await host.device("phone", ["workspace"]);
		const page = await host.attach("phone");
		if (!page) throw new Error("attach failed");
		let id = 0;
		const report = async (dirtyTabId: string | null): Promise<void> => {
			await page.receive(
				JSON.stringify({ t: "inv", id: ++id, ch: IPC_COMMANDS.FILE_EDIT_REPORT, a: [{ dirtyTabId }] }),
			);
			await host.sync();
		};
		const guard = { host: host.router.host, device: "phone" };

		await report("t1");
		expect(pool.fileEdits(guard, "t1")).toBe("dirty");
		expect(pool.releaseTab("t1", undefined, guard)).toBe(false);
		expect(pool.size).toBe(1);
		expect(sidecars[0]?.disposed).toBe(false);

		await report(null);
		expect(pool.releaseTab("t1", undefined, guard)).toBe(true);
		expect(sidecars[0]?.disposed).toBe(true);
		await page.dispose();
	});

	it("does not close a later turn that finished with the same reply", () => {
		const { pool, sidecars } = fakePool();
		const { win } = fakeWindow(1);
		pool.acquire("/a", win, "child");
		const child = sidecars[0]!;
		child.emitStatus("ready");
		const end = { type: "agent_end", messages: [{ role: "assistant", content: "Done.", stopReason: "stop" }] };
		child.emitEvents([{ type: "agent_start" }, end]);
		const collected = closeTurn(pool, win, "child");
		expect(collected.turn).toBeGreaterThan(0);
		expect(pool.tabsForWindow(win)[0]?.lastRun).toEqual({ id: collected.turn, stopReason: "stop", reply: "Done." });
		expect(pool.resumeFacts()[0]?.lastRun?.id).toBe(collected.turn);

		child.emitEvents([{ type: "agent_start" }]);
		expect(pool.releaseTab("child", collected)).toBe(false);
		child.emitEvents([end]);
		const current = closeTurn(pool, win, "child");
		expect(current.turn).toBeGreaterThan(collected.turn);
		expect(pool.tabsForWindow(win)[0]?.lastRun).toEqual({ id: current.turn, stopReason: "stop", reply: "Done." });
		expect(pool.releaseTab("child", collected)).toBe(false);
		expect(child.disposed).toBe(false);
		expect(pool.releaseTab("child", current)).toBe(true);
		expect(child.disposed).toBe(true);
	});

	it("replaces a missed host turn and its outcome together, even when the reply is identical", () => {
		const { pool, sidecars } = fakePool();
		const { win } = fakeWindow(1);
		pool.acquire("/a", win, "child", undefined, "agent", undefined, false, false, false, undefined, "host");
		const child = sidecars[0]!;
		child.emitStatus("ready");
		const host = { omp: "first", turn: 90 };
		const outcome = { stopReason: "stop", reply: "Done." };
		child.emitEvents([
			{ type: "agent_start" },
			{ type: "agent_end", hostTurn: host, messages: [{ role: "assistant", content: "Done." }] },
		]);
		const collected = closeTurn(pool, win, "child");
		expect(collected.host).toEqual(host);
		expect(pool.canReleaseTab("child", collected)).toBe(true);

		child.emitLinkStatus("starting");
		const reading = { running: false, turn: false, hostTurn: { ...host, turn: 91 }, lastRun: outcome };
		child.emit("hostRun", reading);
		child.emitStatus("ready");
		const current = closeTurn(pool, win, "child");
		expect(current.host).toEqual(reading.hostTurn);
		expect(current.turn).toBeGreaterThan(collected.turn);
		expect(current.turn).not.toBe(reading.hostTurn.turn);
		expect(pool.tabsForWindow(win)[0]?.lastRun).toEqual({ ...outcome, id: current.turn });
		expect(pool.resumeFacts()[0]?.lastRun?.id).toBe(current.turn);
		child.emit("hostRun", reading);
		expect(closeTurn(pool, win, "child")).toEqual(current);
		expect(pool.canReleaseTab("child", collected)).toBe(false);
		expect(pool.releaseTab("child", collected)).toBe(false);
		// Even a matching local number cannot stand in for a different host's observation.
		expect(pool.canReleaseTab("child", { ...current, host })).toBe(false);
		expect(pool.canReleaseTab("child", current)).toBe(true);
		child.emitExtensionUi("late");
		expect(pool.releaseTab("child", current)).toBe(false);
		expect(child.disposed).toBe(false);

		child.emit("hostRun", { running: false, turn: false, hostTurn: { ...host, turn: 92 } });
		expect(pool.tabsForWindow(win)[0]).not.toHaveProperty("lastRun");
		expect(pool.tabsForWindow(win)[0]).not.toHaveProperty("closeTurn");
		child.emit("hostRun", { ...reading, hostTurn: { omp: "replacement", turn: 91 } });
		const replacement = closeTurn(pool, win, "child");
		expect(replacement.host).toEqual({ omp: "replacement", turn: 91 });
		expect(replacement.turn).toBeGreaterThan(current.turn);
		expect(pool.tabsForWindow(win)[0]?.lastRun).toEqual({ ...outcome, id: replacement.turn });
	});

	it("uses only the settling event's host stamp and never reuses it after a restart", () => {
		const { pool, sidecars } = fakePool();
		const { win } = fakeWindow(1);
		pool.acquire("/a", win, "child", undefined, "agent", undefined, false, false, false, undefined, "host");
		const child = sidecars[0]!;
		const zero = { omp: "old", turn: 0 };
		child.emit("status", { status: "ready" }, zero);
		expect(closeTurn(pool, win, "child").host).toEqual(zero);
		const failed = { ...zero, turn: 2 };
		child.emitEvents([
			{ type: "agent_start" },
			{ type: "agent_end", hostTurn: { ...zero, turn: 1 } },
			{ type: "agent_start" },
			{ type: "auto_retry_start", errorMessage: "retry" },
			{ type: "agent_end" },
			{ type: "auto_retry_end", success: false, finalError: "failed", hostTurn: failed },
		]);
		const collected = closeTurn(pool, win, "child");
		expect(collected.host).toEqual(failed);
		expect(pool.tabsForWindow(win)[0]?.lastRun).toEqual({
			id: collected.turn,
			stopReason: "error",
			errorMessage: "failed",
		});
		child.emit("status", { status: "ready" }, zero);
		expect(closeTurn(pool, win, "child")).toEqual(collected);

		const fresh = { omp: "new", turn: 0 };
		child.emitStatus("restarting");
		child.emit("status", { status: "ready" }, fresh);
		expect(pool.tabsForWindow(win)[0]).not.toHaveProperty("lastRun");
		expect(closeTurn(pool, win, "child")).toEqual({ ...collected, turn: 0, host: fresh });
		expect(pool.canReleaseTab("child", collected)).toBe(false);
		child.emitEvents([{ type: "agent_start" }, { type: "agent_end", isTerminal: false, hostTurn: failed }]);
		child.emit("status", { status: "ready" }, fresh);
		expect(pool.tabsForWindow(win)[0]).not.toHaveProperty("closeTurn");
		expect(pool.releaseTab("child", collected)).toBe(false);
	});

	it("releases a dead worker by its exit fence, including a crash before agent_end", () => {
		const { pool, sidecars } = fakePool();
		const { win } = fakeWindow(1);
		pool.acquire("/a", win, "child");
		const child = sidecars[0]!;
		child.emitStatus("ready");
		const initial = closeTurn(pool, win, "child");
		child.emitAgentEvents(["agent_start"]);
		child.emitStatus("exited");
		const exit = closeTurn(pool, win, "child");
		expect(pool.canReleaseTab("child", initial)).toBe(false);
		pool.setScheduledRetry("child", { at: 1_000, attempt: 1 });
		expect(pool.canReleaseTab("child", exit)).toBe(false);
		pool.setScheduledRetry("child", undefined);
		child.emitStatus("restarting");
		expect(pool.canReleaseTab("child", exit)).toBe(false);
		child.emitStatus("error");
		expect(pool.canReleaseTab("child", exit)).toBe(false);
		expect(pool.releaseTab("child", closeTurn(pool, win, "child"))).toBe(true);
	});

	it("keeps a child for a late question, compaction or continuation, but not a status notice", () => {
		const { pool, sidecars } = fakePool();
		const { win } = fakeWindow(1);
		pool.acquire("/a", win, "child");
		const child = sidecars[0]!;
		child.emitStatus("ready");
		child.emitAgentEvents(["agent_start", "agent_end"]);
		const collected = closeTurn(pool, win, "child");
		const released = vi.fn();
		pool.onTabReleased = released;
		child.emitExtensionUi("question");
		expect(pool.releaseTab("child", collected)).toBe(false);
		child.emitUiRequest({ id: "cancel", method: "cancel", targetId: "question" });
		child.emitAgentEvents(["auto_compaction_start"]);
		expect(pool.releaseTab("child", collected)).toBe(false);
		child.emitAgentEvents(["auto_compaction_end"]);
		pool.setResuming("child", true);
		expect(pool.releaseTab("child", collected)).toBe(false);
		pool.setResuming("child", false);
		pool.setAwaitingConnection("child", true);
		expect(pool.releaseTab("child", collected)).toBe(false);
		pool.setAwaitingConnection("child", false);
		pool.setScheduledRetry("child", { at: 1_000, attempt: 1 });
		expect(pool.releaseTab("child", collected)).toBe(false);
		pool.setScheduledRetry("child", undefined);
		child.emitStatus("restarting");
		expect(pool.releaseTab("child", collected)).toBe(false);
		child.emitStatus("ready");
		const notice = { id: "index", method: "setStatus", statusKey: "index", statusText: "Indexed" };
		child.emitUiRequest(notice);
		child.emit("openAsks", [notice]);
		expect(released).not.toHaveBeenCalled();
		expect(pool.releaseTab("child", collected)).toBe(true);
		expect(released).toHaveBeenCalledTimes(1);
	});

	it("rejects a malformed fence and a replaced entry, but an ordinary close still releases a busy child", () => {
		const { pool, sidecars } = fakePool();
		const { win } = fakeWindow(1);
		pool.acquire("/a", win, "child");
		sidecars[0]!.emitStatus("ready");
		const collected = closeTurn(pool, win, "child");
		// @ts-expect-error A preflight without a fence is never a manual close.
		expect(pool.canReleaseTab("child")).toBe(false);
		for (const invalid of [
			null,
			{},
			{ ...collected, turn: "0" },
			[collected.pool, collected.entry, 0],
			{ ...collected, host: null },
			{ ...collected, host: ["omp", 0] },
			{ ...collected, host: { omp: "omp", turn: 0, unknown: true } },
		]) {
			// @ts-expect-error The native preflight and removal reject the same malformed input.
			expect(pool.canReleaseTab("child", invalid)).toBe(false);
			// @ts-expect-error The native boundary also receives malformed wire input.
			expect(pool.releaseTab("child", invalid)).toBe(false);
		}
		expect(pool.releaseTab("child", collected)).toBe(true);
		pool.acquire("/b", win, "child");
		const replacement = sidecars[1]!;
		replacement.emitStatus("ready");
		const current = closeTurn(pool, win, "child");
		expect(current).toEqual({ ...collected, entry: expect.any(Number) });
		expect(current.entry).not.toBe(collected.entry);
		expect(pool.releaseTab("child", collected)).toBe(false);
		replacement.emitAgentEvents(["agent_start"]);
		expect(pool.releaseTab("child")).toBe(true);
		expect(replacement.disposed).toBe(true);
	});

	it("can close a restored sleeping tab but never reuses its zero-turn fence after a run starts", () => {
		const { pool, sidecars } = fakePool();
		const { win } = fakeWindow(1);
		pool.restoreLayout(win, {
			version: 1,
			activeIndex: 1,
			tabs: [
				{ cwd: "/a", kind: "agent", sessionPath: "/s/a.jsonl" },
				{ cwd: "/b", kind: "agent", sessionPath: "/s/b.jsonl" },
			],
		});
		const [sleeping, waking] = pool.tabsForWindow(win);
		expect(sleeping!.status).toBe("asleep");
		const restored = closeTurn(pool, win, sleeping!.tabId);
		expect(restored.turn).toBe(0);
		expect(pool.releaseTab(sleeping!.tabId, restored)).toBe(true);
		sidecars[1]!.emitStatus("ready");
		const before = closeTurn(pool, win, waking!.tabId);
		sidecars[1]!.emitEvents([{ type: "agent_start" }, { type: "agent_end", isTerminal: false }]);
		expect(pool.releaseTab(waking!.tabId, before)).toBe(false);
	});

	it("has no limit on tabs: an 11th, 12th… tab still acquires, and a restore keeps them all", () => {
		const { pool } = fakePool();
		const fw1 = fakeWindow(1);
		const fw2 = fakeWindow(2);
		for (let index = 0; index < 12; index++) {
			expect(pool.acquire(`/w-${index}`, index % 2 ? fw2.win : fw1.win, `tab-${index}`)).not.toBeNull();
		}
		expect(pool.size).toBe(12);

		const fw3 = fakeWindow(3);
		const tabs = Array.from({ length: 12 }, (_, index) => ({ cwd: `/r-${index}`, kind: "agent" as const }));
		expect(pool.restoreLayout(fw3.win, { version: 1, activeIndex: 11, tabs })).toBe(12);
		expect(pool.tabsForWindow(fw3.win)).toHaveLength(12);
		expect(pool.size).toBe(24);
	});

	it("releases every tab of a closed window", () => {
		const { pool, sidecars } = fakePool();
		const fw1 = fakeWindow(1);
		const fw2 = fakeWindow(2);
		pool.acquire("/a", fw1.win, "tab-a");
		pool.acquire("/b", fw1.win, "tab-b");
		pool.acquire("/c", fw2.win, "tab-c");

		fw1.close();
		expect(sidecars[0]?.disposed).toBe(true);
		expect(sidecars[1]?.disposed).toBe(true);
		expect(sidecars[2]?.disposed).toBe(false);
		expect(pool.size).toBe(1);
		expect(pool.activeTabForWindow(fw2.win)).toBe("tab-c");
		expect(pool.sidecarForWindow(fw2.win)).toBe(sidecars[2]);

		// Late events from the surviving window still forward normally.
		sidecars[2]?.emitStatus("ready");
		expect(fw2.sentTo(IPC_EVENTS.SIDECAR_STATUS)).toHaveLength(1);
	});

	it("releases a closed window's tabs when a background tab goes first, never reading the destroyed window", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		expect(pool.setActiveTab(fw.win, "tab-b")).toBe(true);
		// tab-a (registered first) is released first, while tab-b is still the window's active tab.
		fw.close();
		expect(sidecars.map(sidecar => sidecar.disposed)).toEqual([true, true]);
		expect(pool.size).toBe(0);
	});
});

describe("SidecarPool restartOnNewOmp (omp updated on this computer)", () => {
	const tick = () => new Promise<void>(resolve => setImmediate(resolve));

	function tabs() {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		pool.acquire("/c", fw.win, "tab-c", undefined, "agent", undefined, false, false, true);
		pool.acquire("/d", fw.win, "tab-d", undefined, "agent", undefined, false, false, false, undefined, "host-1");
		const [a, b, c, d] = sidecars;
		for (const sidecar of [a, b, d]) sidecar?.emitStatus("ready");
		pool.noteSessionFile("tab-a", "/sessions/a.jsonl");
		pool.noteSessionFile("tab-b", "/sessions/b.jsonl");
		return { pool, a: a!, b: b!, c: c!, d: d! };
	}

	it("restarts idle tabs now on their own session, leaves a never-started tab and a paired host's tab alone, and counts the busy ones", () => {
		const { pool, a, b, c, d } = tabs();
		b.emitAgentEvents(["agent_start"]);
		const before = {
			a: a.restartArgs.length,
			b: b.restartArgs.length,
			c: c.restartArgs.length,
			d: d.restartArgs.length,
		};
		expect(pool.restartOnNewOmp()).toBe(1);
		expect(a.restartArgs.slice(before.a)).toEqual([{ cwd: undefined, sessionPath: "/sessions/a.jsonl" }]);
		expect(b.restartArgs).toHaveLength(before.b);
		expect(c.restartArgs).toHaveLength(before.c);
		expect(d.restartArgs).toHaveLength(before.d);
	});

	it("restarts a busy tab only once its turn ends, one tick after the last events, and then never again", async () => {
		const { pool, b } = tabs();
		b.emitAgentEvents(["agent_start"]);
		const before = b.restartArgs.length;
		pool.restartOnNewOmp();
		await tick();
		expect(b.restartArgs).toHaveLength(before);
		// The turn ends: the restart is not inside the event dispatch (the window's forwarder runs first) but right after.
		b.emitAgentEvents(["agent_end"]);
		expect(b.restartArgs).toHaveLength(before);
		await tick();
		expect(b.restartArgs.slice(before)).toEqual([{ cwd: undefined, sessionPath: "/sessions/b.jsonl" }]);
		// A later turn does not restart it again.
		b.emitAgentEvents(["agent_start"]);
		b.emitAgentEvents(["agent_end"]);
		await tick();
		expect(b.restartArgs).toHaveLength(before + 1);
	});

	it("waits through background work that keeps the session busy after agent_end", async () => {
		const { pool, b } = tabs();
		b.emitAgentEvents(["agent_start"]);
		b.emit("promptResult", { type: "prompt_result", sessionSettled: false });
		pool.restartOnNewOmp();
		const before = b.restartArgs.length;
		b.emitAgentEvents(["agent_end"]);
		await tick();
		expect(b.restartArgs).toHaveLength(before);
		b.emit("sessionSettled", { type: "session_settled" });
		await tick();
		expect(b.restartArgs).toHaveLength(before + 1);
	});

	it("forgets a waiting tab that was closed", async () => {
		const { pool, b } = tabs();
		b.emitAgentEvents(["agent_start"]);
		pool.restartOnNewOmp();
		const before = b.restartArgs.length;
		pool.releaseTab("tab-b");
		b.emitAgentEvents(["agent_end"]);
		await tick();
		expect(b.restartArgs).toHaveLength(before);
	});

	it("waits for a tab whose relaunch continuation is owed, and restarts it once the continuation ended without a turn", async () => {
		const { pool, a } = tabs();
		let owed = true;
		pool.continuationOwed = tab => tab === "tab-a" && owed;
		const before = a.restartArgs.length;
		expect(pool.restartOnNewOmp()).toBe(1);
		// Still owed: nothing restarts the omp its restore may be on its way to.
		pool.ompRestartIfWaiting("tab-a");
		await tick();
		expect(a.restartArgs).toHaveLength(before);
		owed = false;
		pool.ompRestartIfWaiting("tab-a");
		await tick();
		expect(a.restartArgs.slice(before)).toEqual([{ cwd: undefined, sessionPath: "/sessions/a.jsonl" }]);
		pool.ompRestartIfWaiting("tab-a");
		await tick();
		expect(a.restartArgs).toHaveLength(before + 1);
	});

	it("restarts a tab whose restored turn started only once that turn ends", async () => {
		const { pool, a } = tabs();
		let owed = true;
		pool.continuationOwed = tab => tab === "tab-a" && owed;
		const before = a.restartArgs.length;
		pool.restartOnNewOmp();
		a.emitAgentEvents(["agent_start"]);
		owed = false;
		pool.ompRestartIfWaiting("tab-a");
		await tick();
		expect(a.restartArgs).toHaveLength(before);
		a.emitAgentEvents(["agent_end"]);
		await tick();
		expect(a.restartArgs.slice(before)).toEqual([{ cwd: undefined, sessionPath: "/sessions/a.jsonl" }]);
	});
});

describe("SidecarPool releaseIdle (a quiet tab gives its omp back while memory is short)", () => {
	function tabs() {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
		pool.acquire("/b", fw.win, "tab-b", "/sessions/b.jsonl");
		const [a, b] = sidecars;
		for (const sidecar of [a, b]) sidecar?.emitStatus("ready");
		pool.setActiveTab(fw.win, "tab-a");
		return { pool, fw, a: a!, b: b! };
	}
	const quiet = (pool: SidecarPool) => Object.fromEntries(pool.memoryTabs().map(tab => [tab.tabId, tab.quiet]));

	it("releases a hidden, settled tab and starts it again on its own session when it is shown", async () => {
		const { pool, fw, a, b } = tabs();
		expect(quiet(pool)).toEqual({ "tab-a": false, "tab-b": true });
		expect(await pool.releaseIdle("tab-a")).toBe(false);
		expect(await pool.releaseIdle("tab-b")).toBe(true);
		expect(a.slept).toBe(0);
		expect(b.slept).toBe(1);
		expect(pool.sidecarOf("tab-b")?.status).toBe("asleep");
		const before = b.restartArgs.length;
		pool.setActiveTab(fw.win, "tab-b");
		expect(b.restartArgs.slice(before)).toEqual([{ cwd: undefined, sessionPath: "/sessions/b.jsonl" }]);
	});

	it("keeps a tab while anything in it is live: a turn, an ask, a draft, unsettled work, a viewer", async () => {
		const turn = tabs();
		turn.b.emitAgentEvents(["agent_start"]);
		expect(await turn.pool.releaseIdle("tab-b")).toBe(false);

		const ask = tabs();
		ask.b.emitExtensionUi("ask-1");
		expect(await ask.pool.releaseIdle("tab-b")).toBe(false);

		const draft = tabs();
		draft.pool.noteDraft("tab-b", 1, "set_next_prompt_draft", false);
		expect(await draft.pool.releaseIdle("tab-b")).toBe(false);

		// Stock still has a background job or delivery that could wake it.
		const pending = tabs();
		pending.b.settled = false;
		expect(await pending.pool.releaseIdle("tab-b")).toBe(false);

		const viewed = tabs();
		viewed.pool.attachViewer(fakeWindow(2).win, "tab-b");
		expect(await viewed.pool.releaseIdle("tab-b")).toBe(false);

		for (const rig of [turn, ask, draft, pending, viewed]) expect(rig.b.slept).toBe(0);
		for (const rig of [turn, ask, draft, viewed]) expect(quiet(rig.pool)["tab-b"]).toBe(false);
		// Nothing live but stock's own word: the pool reads it quiet and asks stock before it releases.
		expect(quiet(pending.pool)["tab-b"]).toBe(true);
	});

	it("leaves a tab an agent opened, and one on no saved session", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
		pool.acquire("/b", fw.win, "tab-b", "/sessions/b.jsonl");
		// A new session nothing was written to yet: no file to start again from.
		pool.acquire("/c", fw.win, "tab-c");
		for (const sidecar of sidecars) sidecar.emitStatus("ready");
		pool.setActiveTab(fw.win, "tab-a");
		expect(await pool.releaseIdle("tab-c")).toBe(false);
		expect(quiet(pool)["tab-b"]).toBe(true);
		pool.setTabOpener("tab-b", "tab-a");
		expect(await pool.releaseIdle("tab-b")).toBe(false);
		expect(sidecars[1]?.slept).toBe(0);
	});
});

describe("SidecarPool releaseIdle for every backend (AgentAdapter::hibernate, E3)", () => {
	type Backend =
		| { kind: "omp" }
		| { kind: "provider_cli"; provider: string }
		| { kind: "direct_api"; provider: string };
	/** Two tabs of one window, the second hidden, settled and running `backend`. */
	function tabs(backend: Backend) {
		const pool = new SidecarPool(cwd => {
			const sidecar = new FakeSidecar(cwd);
			if (cwd === "/b" && backend.kind !== "omp") Object.assign(sidecar, { backend });
			return sidecar as unknown as SidecarLike;
		});
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
		pool.acquire("/b", fw.win, "tab-b", "/sessions/b.jsonl");
		const a = pool.sidecarOf("tab-a") as unknown as FakeSidecar;
		const b = pool.sidecarOf("tab-b") as unknown as FakeSidecar;
		for (const sidecar of [a, b]) sidecar.emitStatus("ready");
		pool.setActiveTab(fw.win, "tab-a");
		return { pool, fw, b };
	}
	const SLEEPS: Array<[string, Backend]> = [
		["omp", { kind: "omp" }],
		["Claude Code", { kind: "provider_cli", provider: "claude_code" }],
		["Codex", { kind: "provider_cli", provider: "codex" }],
		["Antigravity", { kind: "provider_cli", provider: "antigravity" }],
		["a Direct API", { kind: "direct_api", provider: "anthropic" }],
	];

	for (const [name, backend] of SLEEPS) {
		it(`sleeps a quiet ${name} tab and wakes it on its own session when it is shown`, async () => {
			const { pool, fw, b } = tabs(backend);
			const listed = pool.memoryTabs().find(tab => tab.tabId === "tab-b");
			expect(listed).toMatchObject({ quiet: true, supportsHibernation: true });
			if (backend.kind !== "omp") expect(listed?.backend).toEqual(backend);
			expect(await pool.releaseIdle("tab-b")).toBe(true);
			expect(b.slept).toBe(1);
			expect(pool.sidecarOf("tab-b")?.status).toBe("asleep");
			const before = b.restartArgs.length;
			pool.setActiveTab(fw.win, "tab-b");
			expect(b.restartArgs.slice(before)).toEqual([{ cwd: undefined, sessionPath: "/sessions/b.jsonl" }]);
		});
	}

	it("never asks omp's settle predicate of another backend's tab", async () => {
		const { pool, b } = tabs({ kind: "provider_cli", provider: "codex" });
		// Only omp answers `get_state`; another backend's lane refuses it, so it must not decide the release.
		b.settled = false;
		expect(await pool.releaseIdle("tab-b")).toBe(true);
		expect(b.rpcCommands.some(command => command.type === "get_state")).toBe(false);
	});

	it("reports a native checkpoint failure and keeps the live session", async () => {
		const { pool, b } = tabs({ kind: "provider_cli", provider: "codex" });
		vi.spyOn(b, "sleep").mockImplementation(() => Promise.reject(new Error("checkpoint failed")));
		await expect(pool.releaseIdle("tab-b")).rejects.toThrow("checkpoint failed");
		expect(pool.sidecarOf("tab-b")?.status).toBe("ready");
	});

	it("counts a checkpoint superseded by a wake as a kept session", async () => {
		const { pool, b } = tabs({ kind: "provider_cli", provider: "codex" });
		vi.spyOn(b, "sleep").mockImplementation(() => {});
		expect(await pool.releaseIdle("tab-b")).toBe(false);
	});

	it("lists each tab by its own id with the lane its sidecar runs now, which a reopen replaces", () => {
		const { pool } = tabs({ kind: "provider_cli", provider: "claude_code" });
		const b = pool.sidecarOf("tab-b") as unknown as FakeSidecar;
		Object.assign(b, { laneTab: "lane-uuid-999" });
		expect(pool.memoryTabs().find(tab => tab.tabId === "tab-b")).toMatchObject({ laneTab: "lane-uuid-999" });
		Object.assign(b, { laneTab: "lane-uuid-1000" });
		expect(pool.memoryTabs().find(tab => tab.tabId === "tab-b")).toMatchObject({ laneTab: "lane-uuid-1000" });
		expect(pool.memoryTabs().find(tab => tab.tabId === "tab-a")?.laneTab).toBeUndefined();
	});

	it("keeps a generic terminal tab, whose backend cannot hibernate", async () => {
		const { pool, b } = tabs({ kind: "provider_cli", provider: "generic_pty" });
		expect(pool.memoryTabs().find(tab => tab.tabId === "tab-b")).toMatchObject({ supportsHibernation: false });
		expect(await pool.releaseIdle("tab-b")).toBe(false);
		expect(b.slept).toBe(0);
	});

	it("keeps another backend's tab while it is live, as an omp tab", async () => {
		const { pool, b } = tabs({ kind: "direct_api", provider: "anthropic" });
		b.emitAgentEvents(["agent_start"]);
		expect(await pool.releaseIdle("tab-b")).toBe(false);
		expect(b.slept).toBe(0);
	});
});

describe("SidecarPool sleepWorkspace (the person's Sleep workspace)", () => {
	it("sleeps the workspace's hidden, quiet tabs, keeps a shown one and one that cannot sleep, and leaves others", async () => {
		const pty = { kind: "provider_cli", provider: "generic_pty" };
		const pool = new SidecarPool(cwd => {
			const sidecar = new FakeSidecar(cwd);
			if (cwd === "/w/a/term") Object.assign(sidecar, { backend: pty });
			return sidecar as unknown as SidecarLike;
		});
		const fw = fakeWindow(1);
		pool.acquire("/w/a", fw.win, "tab-shown", "/sessions/shown.jsonl");
		pool.acquire("/w/a/sub", fw.win, "tab-hidden", "/sessions/hidden.jsonl");
		pool.acquire("/w/a/term", fw.win, "tab-pty", "/sessions/pty.jsonl");
		pool.acquire("/w/ab", fw.win, "tab-other", "/sessions/other.jsonl");
		for (const id of ["tab-shown", "tab-hidden", "tab-pty", "tab-other"])
			(pool.sidecarOf(id) as unknown as FakeSidecar).emitStatus("ready");
		pool.setActiveTab(fw.win, "tab-shown");
		const result = await pool.sleepWorkspace("/w/a");
		expect(result.slept.map(tab => tab.tabId)).toEqual(["tab-hidden"]);
		expect(Object.fromEntries(result.kept.map(tab => [tab.tabId, tab.reason]))).toEqual({
			"tab-shown": "in-use",
			"tab-pty": "cannot-sleep",
		});
		expect(pool.sidecarOf("tab-hidden")?.status).toBe("asleep");
		expect((pool.sidecarOf("tab-other") as unknown as FakeSidecar).slept).toBe(0);
		expect((pool.sidecarOf("tab-shown") as unknown as FakeSidecar).slept).toBe(0);
	});
});

describe("SidecarPool applyExtensionUpdate (extensions updated on this computer)", () => {
	const tick = () => new Promise<void>(resolve => setImmediate(resolve));
	const reloadPlan = { reload: true, restart: false, reconnect: [] as string[] };

	function tabs() {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		pool.acquire("/a", fw.win, "tab-c", undefined, "agent", undefined, false, false, true);
		pool.acquire("/d", fw.win, "tab-d", undefined, "agent", undefined, false, false, false, undefined, "host-1");
		const [a, b, c, d] = sidecars;
		for (const sidecar of [a, b, d]) sidecar?.emitStatus("ready");
		pool.noteSessionFile("tab-a", "/sessions/a.jsonl");
		pool.noteSessionFile("tab-b", "/sessions/b.jsonl");
		return { pool, a: a!, b: b!, c: c!, d: d! };
	}

	it("reloads idle ready tabs now; skips asleep tabs and a paired host's tab; counts busy ones", () => {
		const { pool, a, b, c, d } = tabs();
		b.emitAgentEvents(["agent_start"]);
		expect(pool.applyExtensionUpdate(reloadPlan)).toBe(1);
		expect(a.reloads).toEqual([reloadPlan]);
		expect(b.reloads).toEqual([]);
		expect(c.reloads).toEqual([]);
		expect(d.reloads).toEqual([]);
		expect(a.restartArgs).toEqual([]);
	});

	it("skips a starting tab", () => {
		const { pool, c } = tabs();
		c.emitStatus("starting");
		expect(pool.applyExtensionUpdate(reloadPlan)).toBe(0);
		expect(c.reloads).toEqual([]);
	});

	it("restarts an idle tab on its session file for a restart plan", () => {
		const { pool, a } = tabs();
		pool.applyExtensionUpdate({ reload: false, restart: true, reconnect: [] });
		expect(a.restartArgs).toEqual([{ cwd: undefined, sessionPath: "/sessions/a.jsonl" }]);
		expect(a.reloads).toEqual([]);
	});

	it("applies to a busy tab one tick after its turn ends, merged, restart winning over reload, and only once", async () => {
		const { pool, b } = tabs();
		b.emitAgentEvents(["agent_start"]);
		pool.applyExtensionUpdate({ reload: true, restart: false, reconnect: ["x"] });
		pool.applyExtensionUpdate({ reload: false, restart: true, reconnect: ["y"] });
		await tick();
		expect(b.restartArgs).toEqual([]);
		b.emitAgentEvents(["agent_end"]);
		expect(b.restartArgs).toEqual([]);
		await tick();
		expect(b.restartArgs).toEqual([{ cwd: undefined, sessionPath: "/sessions/b.jsonl" }]);
		expect(b.reloads).toEqual([]);
		b.emitAgentEvents(["agent_start"]);
		b.emitAgentEvents(["agent_end"]);
		await tick();
		expect(b.restartArgs).toHaveLength(1);
	});

	it("merges reload and reconnect names of a busy tab into one reload after the turn", async () => {
		const { pool, b } = tabs();
		b.emitAgentEvents(["agent_start"]);
		pool.applyExtensionUpdate({ reload: false, restart: false, reconnect: ["x"] });
		pool.applyExtensionUpdate({ reload: true, restart: false, reconnect: ["x", "y"] });
		b.emitAgentEvents(["agent_end"]);
		await tick();
		expect(b.reloads).toEqual([{ reload: true, restart: false, reconnect: ["x", "y"] }]);
	});

	it("forgets a waiting tab that was closed", async () => {
		const { pool, b } = tabs();
		b.emitAgentEvents(["agent_start"]);
		pool.applyExtensionUpdate(reloadPlan);
		pool.releaseTab("tab-b");
		b.emitAgentEvents(["agent_end"]);
		await tick();
		expect(b.reloads).toEqual([]);
	});

	it("lists the distinct working directories of local tabs, asleep ones included, not a paired host's", () => {
		const { pool } = tabs();
		expect(pool.workspaceDirs()).toEqual(["/a", "/b"]);
	});
});

describe("SidecarPool session ownership (F-OWN)", () => {
	const tick = () => new Promise<void>(resolve => setImmediate(resolve));

	it("renames reach the attached tab even mid-run; a delete closes it only while idle", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/s.jsonl");
		const [sidecar] = sidecars;
		const rename = { type: "set_session_name", name: "Renamed", sessionPath: "/sessions/s.jsonl" } as const;

		// A spawn in flight has nobody to answer yet.
		expect(await pool.commandForSession("/sessions/s.jsonl", rename)).toBeNull();
		sidecar?.emitStatus("ready");

		sidecar?.emitAgentEvents(["agent_start"]);
		expect(await pool.closeSessionTab("/sessions/s.jsonl")).toBe(false);
		expect(sidecar?.disposed).toBe(false);
		expect((await pool.commandForSession("/sessions/s.jsonl", rename))?.success).toBe(true);
		expect(sidecar?.rpcCommands).toEqual([rename]);
		expect(await pool.commandForSession("/sessions/other.jsonl", rename)).toBeNull();

		sidecar?.emitAgentEvents(["agent_end"]);
		const closing = pool.closeSessionTab("/sessions/s.jsonl");
		expect(sidecar?.disposed).toBe(true);
		sidecar?.exited.resolve();
		expect(await closing).toBe(true);
	});

	it("blocks deletes, not renames, while automatic compaction is in flight", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/s.jsonl");
		const [sidecar] = sidecars;
		sidecar?.emitStatus("ready");
		sidecar?.emitAgentEvents(["auto_compaction_start"]);

		expect(pool.tabsForWindow(fw.win)[0]?.compacting).toBe(true);
		expect(await pool.closeSessionTab("/sessions/s.jsonl")).toBe(false);
		expect(
			(
				await pool.commandForSession("/sessions/s.jsonl", {
					type: "set_session_name",
					name: "Renamed",
					sessionPath: "/sessions/s.jsonl",
				})
			)?.success,
		).toBe(true);

		sidecar?.emitAgentEvents(["auto_compaction_end"]);
		expect(pool.tabsForWindow(fw.win)[0]?.compacting).toBe(false);
		const closing = pool.closeSessionTab("/sessions/s.jsonl");
		sidecar?.exited.resolve();
		expect(await closing).toBe(true);
	});

	it("announceClosed tells the owner's window a tab main released is gone, with the rest of its list", () => {
		const { pool } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
		pool.acquire("/b", fw.win, "tab-b", "/sessions/b.jsonl");
		expect(pool.releaseTab("tab-a")).toBe(true);
		pool.announceClosed(fw.win, "tab-a");
		expect(fw.sentTo(IPC_EVENTS.TAB_LIST_CHANGED).at(-1)?.data).toEqual({
			tabs: pool.tabsForWindow(fw.win),
			closed: ["tab-a"],
		});
		expect(pool.tabsForWindow(fw.win).map(tab => tab.tabId)).toEqual(["tab-b"]);
	});

	it("closeSessionTab closes the owner like a tab close, tells its window and waits for its omp to exit", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
		pool.acquire("/b", fw.win, "tab-b", "/sessions/b.jsonl");
		let settled = false;
		const closing = pool.closeSessionTab("/sessions/a.jsonl").then(closed => {
			settled = true;
			return closed;
		});
		expect(sidecars[0]?.disposed).toBe(true);
		expect(pool.sessionOwner("/sessions/a.jsonl")).toBeNull();
		// The window drops the tab main closed; the saved layout no longer names the session.
		expect(fw.sentTo(IPC_EVENTS.TAB_LIST_CHANGED).at(-1)?.data).toEqual({
			tabs: pool.tabsForWindow(fw.win),
			closed: ["tab-a"],
		});
		expect(pool.tabsForWindow(fw.win).map(tab => tab.tabId)).toEqual(["tab-b"]);
		expect(pool.tabLayoutForWindow(fw.win)?.tabs.map(tab => tab.sessionPath)).toEqual(["/sessions/b.jsonl"]);
		// The file is deleted only once the omp that had it open is gone.
		await tick();
		expect(settled).toBe(false);
		sidecars[0]?.exited.resolve();
		expect(await closing).toBe(true);

		// The window closed the tab itself (CLOSE_TAB) just before the delete: its omp is waited for too.
		pool.releaseTab("tab-b");
		let waited = false;
		const after = pool.closeSessionTab("/sessions/b.jsonl").then(() => {
			waited = true;
		});
		await tick();
		expect(waited).toBe(false);
		sidecars[1]?.exited.resolve();
		await after;
		// A stored session nothing holds has nothing to wait for.
		expect(await pool.closeSessionTab("/sessions/none.jsonl")).toBe(true);
	});

	it("never opens a tab on a session the user deleted, whoever asks (a reopen, a layout, a marker)", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		initDeletedSessions(null);
		deletedSessions().add("/sessions/gone.jsonl");
		expect(pool.acquire("/a", fw.win, "tab-gone", "/sessions/gone.jsonl")).toBeNull();
		expect(
			pool.restoreLayout(fw.win, {
				version: 1,
				activeIndex: 0,
				tabs: [{ cwd: "/a", kind: "agent", sessionPath: "/sessions/gone.jsonl" }],
			}),
		).toBe(0);
		expect(sidecars).toHaveLength(0);
		// The same path on a paired host is another file.
		expect(
			pool.acquire(
				"/a",
				fw.win,
				"tab-host",
				"/sessions/gone.jsonl",
				"agent",
				undefined,
				false,
				false,
				false,
				undefined,
				"host-b",
			),
		).not.toBeNull();
		// The host refuses that tab later (it deleted the session while the tab was away): the tab closes, its window
		// drops it, and the session stays deleted for this device's next restore.
		const hostTab = sidecars.at(-1);
		hostTab?.emit("sessionDeleted", "/sessions/gone.jsonl");
		expect(pool.tabsForWindow(fw.win).map(tab => tab.tabId)).not.toContain("tab-host");
		expect(hostTab?.disposed).toBe(true);
		expect(deletedSessions().has("/sessions/gone.jsonl", "host-b")).toBe(true);
		initDeletedSessions(null);
	});

	// The user's report (29 Oct 2026): a device's relaunch restored tabs on two sessions whose worktrees the host's disk
	// care had removed once their work landed, and those tabs brought the finished sessions back into its sidebar.
	it("closes the tabs a relaunch restored asleep on a finished worktree, on that computer only, never one in use", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		const F07 = "/Users/kim/.omp/wt/gui-f-07-e-contracts-3795397";
		const F05 = "/Users/kim/.omp/wt/gui-f-05-work-time-3795397";
		const open = (tabId: string, cwd: string, sessionPath: string, device: string | undefined, deferStart: boolean) =>
			pool.acquire(cwd, fw.win, tabId, sessionPath, "agent", undefined, false, false, deferStart, undefined, device);
		open("in-use", F07, "/s/f07-in-use.jsonl", "host-b", false);
		open("asleep-07", F07, "/s/f07.jsonl", "host-b", true);
		open("asleep-05", F05, "/s/f05.jsonl", "host-b", true);
		open("other-host", F05, "/s/f05.jsonl", "host-c", true);
		open("elsewhere", "/Users/kim/code/app", "/s/app.jsonl", "host-b", true);
		const asleep07 = sidecars[1];
		expect(asleep07?.status).toBe("asleep");

		expect(pool.closeAsleepTabsIn("host-b", new Set([F07, F05])).sort()).toEqual(["asleep-05", "asleep-07"]);
		expect(pool.tabsForWindow(fw.win).map(tab => tab.tabId)).toEqual(["in-use", "other-host", "elsewhere"]);
		expect(asleep07?.disposed).toBe(true);
		// The window drops them as a deleted session's tabs; the saved layout no longer names them.
		expect(fw.sentTo(IPC_EVENTS.TAB_LIST_CHANGED).at(-1)?.data).toEqual({
			tabs: pool.tabsForWindow(fw.win),
			closed: ["asleep-07", "asleep-05"],
		});
		expect(pool.tabLayoutForWindow(fw.win)?.tabs.map(tab => tab.sessionPath)).toEqual([
			"/s/f07-in-use.jsonl",
			"/s/f05.jsonl",
			"/s/app.jsonl",
		]);
		// No tombstone: a saved worktree restored on the host can open the session again.
		expect(deletedSessions().has("/s/f07.jsonl", "host-b")).toBe(false);
		// This computer's own tabs follow the same rule, apart from a host's.
		open("local-asleep", F07, "/s/local.jsonl", undefined, true);
		expect(pool.closeAsleepTabsIn(undefined, new Set([F07]))).toEqual(["local-asleep"]);
		expect(pool.closeAsleepTabsIn("host-b", new Set([F07]))).toEqual([]);

		// A tab on screen the host refused for that reason (RemoteSidecar `folderGone`) closes the same way.
		sidecars[0]?.emit("folderGone");
		expect(pool.tabsForWindow(fw.win).map(tab => tab.tabId)).toEqual(["other-host", "elsewhere"]);
	});

	// The owner's report (7 Nov 2026): a session another device's tab held on the host opened here as a dead tab whose
	// banner said omp failed to start.
	it("closes a tab a paired host refused because another tab holds its session: shows this computer's, else says where", () => {
		const { pool, sidecars } = fakePool();
		pool.selfDeviceId = () => "me";
		const fw = fakeWindow(1);
		const open = (tabId: string, sessionPath: string) =>
			pool.acquire("/h", fw.win, tabId, sessionPath, "agent", undefined, false, false, false, undefined, "host-b");
		const lastList = () => fw.sentTo(IPC_EVENTS.TAB_LIST_CHANGED).at(-1)?.data;
		open("mine", "/s/a.jsonl");

		// The holder is this computer's tab, named by its id on the host: the window switches to it.
		open("dup", "/s/a-moved.jsonl");
		sidecars[1]?.emit("shownElsewhere", { device: "me", rtab: "mine", name: "PC" });
		expect(sidecars[1]?.disposed).toBe(true);
		expect(lastList()).toEqual({ tabs: pool.tabsForWindow(fw.win), closed: ["dup"], shown: { tabId: "mine" } });

		// Another device's tab holds it: the tab closes and the window says on which device it is open.
		open("theirs", "/s/b.jsonl");
		sidecars[2]?.emit("shownElsewhere", { device: "laptop", rtab: "l1", name: "Laptop" });
		expect(lastList()).toEqual({
			tabs: pool.tabsForWindow(fw.win),
			closed: ["theirs"],
			shown: { host: "host-b", holder: "Laptop" },
		});

		// An older host names no holder: this computer's tab on the same session file, else only the host.
		open("again", "/s/a.jsonl");
		sidecars[3]?.emit("shownElsewhere", null);
		expect(lastList()).toMatchObject({ closed: ["again"], shown: { tabId: "mine" } });
		open("unknown", "/s/c.jsonl");
		sidecars[4]?.emit("shownElsewhere", null);
		expect(lastList()).toMatchObject({ closed: ["unknown"], shown: { host: "host-b" } });

		expect(pool.tabsForWindow(fw.win).map(tab => tab.tabId)).toEqual(["mine"]);
		// Nothing was deleted: the session opens again once its holder lets go.
		expect(deletedSessions().has("/s/b.jsonl", "host-b")).toBe(false);
	});

	it("closes every tab a paired host's deleted sessions leave here, asleep or running, and remembers the delete under that host", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		initDeletedSessions(null);
		const open = (tabId: string, sessionPath: string, device: string | undefined, deferStart: boolean) =>
			pool.acquire(
				"/w",
				fw.win,
				tabId,
				sessionPath,
				"agent",
				undefined,
				false,
				false,
				deferStart,
				undefined,
				device,
			);
		open("asleep", "/s/gone.jsonl", "host-b", true);
		open("running", "/s/gone-too.jsonl", "host-b", false);
		open("kept", "/s/kept.jsonl", "host-b", true);
		open("same-path-elsewhere", "/s/gone.jsonl", "host-c", true);
		open("local", "/s/gone.jsonl", undefined, true);
		expect(pool.deviceSessionFiles("host-b").sort()).toEqual(["/s/gone-too.jsonl", "/s/gone.jsonl", "/s/kept.jsonl"]);
		expect(sidecars[0]?.status).toBe("asleep");
		expect(sidecars[1]?.status).not.toBe("asleep");

		const closed = pool.closeHostDeletedSessions("host-b", ["/s/gone.jsonl", "/s/gone-too.jsonl", "/s/other.jsonl"]);
		expect(closed.sort()).toEqual(["asleep", "running"]);
		expect(pool.tabsForWindow(fw.win).map(tab => tab.tabId)).toEqual(["kept", "same-path-elsewhere", "local"]);
		expect(sidecars[0]?.disposed).toBe(true);
		expect(sidecars[1]?.disposed).toBe(true);
		expect(sidecars[2]?.disposed).toBe(false);
		// The window drops them as a deleted session's tabs.
		expect(fw.sentTo(IPC_EVENTS.TAB_LIST_CHANGED).at(-1)?.data).toMatchObject({
			closed: expect.arrayContaining(["asleep", "running"]),
		});
		// Remembered under that host only: no restore brings the sessions back, and no other file is hidden.
		expect(deletedSessions().has("/s/gone.jsonl", "host-b")).toBe(true);
		expect(deletedSessions().has("/s/other.jsonl", "host-b")).toBe(true);
		expect(deletedSessions().has("/s/gone.jsonl", "host-c")).toBe(false);
		expect(deletedSessions().has("/s/gone.jsonl")).toBe(false);
		expect(open("again", "/s/gone.jsonl", "host-b", true)).toBeNull();
		initDeletedSessions(null);
	});

	it("passes a paired host's review list of the session a tab views to its windows, each item opening on that host", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire(
			"/a",
			fw.win,
			"tab-host",
			"/sessions/run.jsonl",
			"agent",
			undefined,
			false,
			false,
			false,
			undefined,
			"host-b",
		);
		pool.selfDeviceId = () => "me";
		// The host's own child, one the host opened on this computer, and one on a third computer.
		const review = {
			items: [
				{ tabId: "host-child", title: "Child", state: "running" },
				{ tabId: "here-child", title: "Here", state: "running", device: "me" },
				{ tabId: "c-child", title: "On C", state: "running", device: "dev-c" },
			],
			usage: {},
		};
		sidecars.at(-1)?.emit("agentReview", review);
		expect(fw.sent.filter(entry => entry.channel === AGENT_CONTROL_REVIEW).map(entry => entry.data)).toEqual([
			{
				tabId: "tab-host",
				items: [
					{ tabId: "host-child", title: "Child", state: "running", foreign: true, device: "host-b" },
					{ tabId: "here-child", title: "Here", state: "running", foreign: true },
					{ tabId: "c-child", title: "On C", state: "running", foreign: true, device: "dev-c" },
				],
				usage: {},
			},
		]);
	});

	it("a desktop window's restored layout skips a session another desktop window already holds (one session, one tab)", () => {
		const { pool } = fakePool();
		const first = fakeWindow(1);
		const second = fakeWindow(2);
		pool.restoreLayout(first.win, {
			version: 1,
			activeIndex: 0,
			tabs: [{ cwd: "/a", kind: "agent", sessionPath: "/sessions/s.jsonl" }],
		});
		const owner = pool.sessionOwner("/sessions/s.jsonl");
		if (!owner) throw new Error("expected the first window to own the session");

		const restored = pool.restoreLayout(second.win, {
			version: 1,
			activeIndex: 0,
			tabs: [
				{ cwd: "/a", kind: "agent", sessionPath: "/sessions/s.jsonl" },
				{ cwd: "/b", kind: "agent", sessionPath: "/sessions/t.jsonl" },
			],
		});

		expect(restored).toBe(1);
		expect(pool.tabsForWindow(second.win).map(tab => tab.sessionPath)).toEqual(["/sessions/t.jsonl"]);
		expect(pool.sessionOwner("/sessions/s.jsonl")).toEqual(owner);
	});

	it("a phone that viewed a desktop session views it again after a relaunch: one tab, one omp", () => {
		// Before: the desktop holds the session, the phone views that tab and has one of its own.
		const before = fakePool();
		const desktop = fakeWindow(1);
		const phone = fakeWindow(-1);
		const saved = new Map<number, PersistedTabLayout | null>();
		before.pool.onWindowTabsChanged = (win, layout) => saved.set(win.webContents.id, layout);
		before.pool.acquire("/a", desktop.win, "desk", "/sessions/shared.jsonl");
		before.pool.acquire("/b", phone.win, "own", "/sessions/phone.jsonl");
		expect(before.pool.attachViewer(phone.win, "desk")).toBe(true);
		// The phone's saved layout names the session it views too, and its own.
		expect(saved.get(-1)?.tabs.map(tab => tab.sessionPath)).toEqual([
			"/sessions/shared.jsonl",
			"/sessions/phone.jsonl",
		]);
		const desktopLayout = before.pool.tabLayoutForWindow(desktop.win);
		const phoneLayout = saved.get(-1);
		if (!desktopLayout || !phoneLayout) throw new Error("expected both layouts");
		expect(desktopLayout.tabs.map(tab => tab.sessionPath)).toEqual(["/sessions/shared.jsonl"]);

		// Relaunch: the desktop's windows first, then the paired device's (index.ts).
		const after = fakePool();
		const desktop2 = fakeWindow(1);
		const phone2 = fakeWindow(-2);
		after.pool.restoreLayout(desktop2.win, desktopLayout);
		const owner = after.pool.sessionOwner("/sessions/shared.jsonl");
		if (!owner) throw new Error("expected the desktop to own the session again");
		expect(after.pool.restoreLayout(phone2.win, phoneLayout)).toBe(2);

		const phoneTabs = after.pool.tabsForWindow(phone2.win);
		expect(phoneTabs.map(tab => [tab.sessionPath, tab.shared === true])).toEqual([
			["/sessions/shared.jsonl", true],
			["/sessions/phone.jsonl", false],
		]);
		expect(phoneTabs[0]?.tabId).toBe(owner.tabId);
		expect(after.pool.sessionOwner("/sessions/shared.jsonl")).toEqual(owner);
		// One sidecar per session: the desktop's and the phone's own, none for the viewed one.
		expect(after.sidecars).toHaveLength(2);
	});

	it("carries the task an agent opened a tab for from the first status any window hears, and in the tab list", () => {
		const { pool } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire(
			"/parent",
			fakeWindow(2).win,
			"parent",
			"/s/parent.jsonl",
			"agent",
			undefined,
			false,
			false,
			true,
			undefined,
			"studio",
		);
		pool.acquire("/a", fw.win, "tab-a", undefined, "agent", undefined, true, false, false, undefined, undefined, {
			task: "Fix the flaky upload test",
			opener: "parent",
		});
		// A status without it would paint the row "New session" until the next one (the phone read it, 1 in 60).
		const statuses = fw
			.sentTo(IPC_EVENTS.TAB_STATUS)
			.map(sent => sent.data as IpcTabStatusPayload)
			.filter(status => status.tabId === "tab-a");
		expect(statuses.length).toBeGreaterThan(0);
		for (const status of statuses)
			expect(status).toMatchObject({
				task: "Fix the flaky upload test",
				openedBy: "parent",
				openedBySession: "/s/parent.jsonl",
				openedByDevice: "studio",
			});
		expect(pool.tabLayoutForWindow(fw.win)?.tabs[0]).toMatchObject({
			openedBy: "/s/parent.jsonl",
			openedByDevice: "studio",
		});
	});

	it("names a tab that already exists (a relaunched one) in a status and the window's tab list", () => {
		const { pool } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.setTabTask("tab-a", "Fix the flaky upload test");
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({
			tabId: "tab-a",
			task: "Fix the flaky upload test",
		});
		expect(pool.tabsForWindow(fw.win)[0]?.task).toBe("Fix the flaky upload test");
	});

	it("keeps which session opened a tab through a relaunch: the opener's file rides the layout, not its tab id", () => {
		const before = fakePool();
		const fw = fakeWindow(1);
		before.pool.acquire("/a", fw.win, "tab-boss", "/sessions/boss.jsonl");
		before.pool.acquire("/wt/x", fw.win, "tab-child");
		before.pool.noteSessionFile("tab-child", "/sessions/child.jsonl");
		before.pool.setTabOpener("tab-child", "tab-boss");

		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({
			tabId: "tab-child",
			openedBy: "tab-boss",
			openedBySession: "/sessions/boss.jsonl",
		});
		const layout = before.pool.tabLayoutForWindow(fw.win);
		expect(layout?.tabs.map(tab => tab.openedBy)).toEqual([undefined, "/sessions/boss.jsonl"]);
		// What the devices paired to this computer hear of it (their list of its sessions nests the child).
		expect([...before.pool.sessionOpeners()]).toEqual([["/sessions/child.jsonl", "/sessions/boss.jsonl"]]);

		// The opener's tab closing does not forget it: the file is what finds it again.
		before.pool.releaseTab("tab-boss");
		expect(before.pool.tabLayoutForWindow(fw.win)?.tabs[0]?.openedBy).toBe("/sessions/boss.jsonl");
		expect([...before.pool.sessionOpeners()]).toEqual([["/sessions/child.jsonl", "/sessions/boss.jsonl"]]);

		if (!layout) throw new Error("expected a layout");
		const after = fakePool();
		const restoredWindow = fakeWindow(2);
		after.pool.restoreLayout(restoredWindow.win, layout);
		const [boss, child] = after.pool.tabsForWindow(restoredWindow.win);
		expect(child?.openedBySession).toBe("/sessions/boss.jsonl");
		expect(boss?.openedBySession).toBeUndefined();
		expect([...after.pool.sessionOpeners()]).toEqual([["/sessions/child.jsonl", "/sessions/boss.jsonl"]]);
		// Written out again, so a second relaunch still knows.
		expect(after.pool.tabLayoutForWindow(restoredWindow.win)?.tabs[1]?.openedBy).toBe("/sessions/boss.jsonl");
	});

	it("remembers a session's earlier tab ids through relaunches, and only while the tab holds that session", () => {
		const first = fakePool();
		const fw = fakeWindow(1);
		first.pool.acquire("/wt/x", fw.win, "tab-launch1", "/sessions/child.jsonl");
		const layout1 = first.pool.tabLayoutForWindow(fw.win);
		if (!layout1) throw new Error("expected a layout");

		const second = fakePool();
		const w2 = fakeWindow(2);
		second.pool.restoreLayout(w2.win, layout1);
		const id2 = second.pool.tabsForWindow(w2.win)[0]?.tabId as string;
		expect(id2).not.toBe("tab-launch1");
		expect(second.pool.formerTabIds(id2)).toEqual(["tab-launch1"]);
		const layout2 = second.pool.tabLayoutForWindow(w2.win);
		if (!layout2) throw new Error("expected a layout");

		const third = fakePool();
		const w3 = fakeWindow(3);
		third.pool.restoreLayout(w3.win, layout2);
		const id3 = third.pool.tabsForWindow(w3.win)[0]?.tabId as string;
		expect(third.pool.formerTabIds(id3)).toEqual([id2, "tab-launch1"]);
		// Moved onto another session, the old ids name that one no longer.
		third.pool.noteSessionFile(id3, "/sessions/other.jsonl");
		expect(third.pool.formerTabIds(id3)).toEqual([]);
		expect(third.pool.tabLayoutForWindow(w3.win)?.tabs[0]?.formerIds).toEqual([id3]);
	});

	it("names a tab opened with former ids by them, and saves them with its own id", () => {
		const { pool } = fakePool();
		const fw = fakeWindow(1);
		const events: string[][] = [];
		pool.onWindowTabsChanged = (_win, layout) => events.push(layout?.tabs[0]?.formerIds ?? []);
		pool.acquire(
			"/host/work",
			fw.win,
			"tab-new",
			"/host/s/a.jsonl",
			"agent",
			undefined,
			false,
			false,
			false,
			undefined,
			"host-1",
			undefined,
			["rtab-last", "rtab-older"],
		);
		expect(pool.formerTabIds("tab-new")).toEqual(["rtab-last", "rtab-older"]);
		// The first saved layout already carries them: a quit right after the open loses nothing.
		expect(events[0]).toEqual(["tab-new", "rtab-last", "rtab-older"]);
		// Another session in that tab: the ids name it no more.
		pool.noteSessionFile("tab-new", "/host/s/b.jsonl");
		expect(pool.formerTabIds("tab-new")).toEqual([]);
	});

	it("ignores an opener it does not hold", () => {
		const { pool } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.setTabOpener("tab-a", "tab-gone");
		pool.setTabOpener("tab-gone", "tab-a");
		expect(pool.tabsForWindow(fw.win)[0]?.openedBy).toBeUndefined();
	});

	it("reports a session as live only while some process holds it", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.restoreLayout(fw.win, {
			version: 1,
			activeIndex: 1,
			tabs: [
				{ cwd: "/a", kind: "agent", sessionPath: "/sessions/s.jsonl" },
				{ cwd: "/b", kind: "agent" },
			],
		});
		const owner = pool.sessionOwner("/sessions/s.jsonl");
		if (!owner) throw new Error("expected the restored tab to own the session");
		const sidecar = sidecars[0];

		// Unowned paths are never live, and neither is an asleep owner — ipc.ts
		// renames those straight on disk instead of asking a set_session_name
		// that has nobody to answer, rather than refusing it.
		expect(pool.sessionOwnerIsLive("/sessions/other.jsonl")).toBe(false);
		expect(pool.sessionOwnerIsLive("/sessions/s.jsonl")).toBe(false);

		// Showing the tab spawns it, and a spawn in flight counts as live: it is
		// about to read the file.
		expect(pool.setActiveTab(fw.win, owner.tabId)).toBe(true);
		expect(sidecar?.status).toBe("starting");
		expect(pool.sessionOwnerIsLive("/sessions/s.jsonl")).toBe(true);

		sidecar?.emitStatus("ready");
		expect(pool.sessionOwnerIsLive("/sessions/s.jsonl")).toBe(true);
		sidecar?.emitStatus("restarting");
		expect(pool.sessionOwnerIsLive("/sessions/s.jsonl")).toBe(true);

		// A dead process holds nothing.
		sidecar?.emitStatus("exited");
		expect(pool.sessionOwnerIsLive("/sessions/s.jsonl")).toBe(false);
		sidecar?.emitStatus("error");
		expect(pool.sessionOwnerIsLive("/sessions/s.jsonl")).toBe(false);

		// …but a failed health check reports `error` over a process that still
		// holds the file: a delete must go through it, never straight to disk.
		if (sidecar) sidecar.processAlive = true;
		expect(pool.sessionOwnerIsLive("/sessions/s.jsonl")).toBe(true);
	});

	it("registers the owner at acquire-with-sessionPath and unregisters on release", () => {
		const { pool } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/s.jsonl");

		// A duplicate attach consults this: SPAWN_TAB maps it to
		// { tabId: null, ownerTabId, ownerWinId } instead of acquiring.
		expect(pool.sessionOwner("/sessions/s.jsonl")).toEqual({ tabId: "tab-a", winId: 1 });
		expect(pool.sessionOwner("/sessions/other.jsonl")).toBeNull();

		expect(pool.releaseTab("tab-a")).toBe(true);
		expect(pool.sessionOwner("/sessions/s.jsonl")).toBeNull();
	});

	it("learns the file from noteSessionFile (get_state / switch_session reports)", () => {
		const { pool } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		expect(pool.sessionOwner("/sessions/s.jsonl")).toBeNull();

		pool.noteSessionFile("tab-a", "/sessions/s.jsonl");
		expect(pool.sessionOwner("/sessions/s.jsonl")).toEqual({ tabId: "tab-a", winId: 1 });
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({
			tabId: "tab-a",
			sessionPath: "/sessions/s.jsonl",
		});

		// A switch moves the entry: the old file is freed, the new one owned.
		pool.noteSessionFile("tab-a", "/sessions/s2.jsonl");
		expect(pool.sessionOwner("/sessions/s.jsonl")).toBeNull();
		expect(pool.sessionOwner("/sessions/s2.jsonl")).toEqual({ tabId: "tab-a", winId: 1 });

		// get_state with sessionFile null (fresh unsaved session) unregisters.
		pool.noteSessionFile("tab-a", null);
		expect(pool.sessionOwner("/sessions/s2.jsonl")).toBeNull();
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({ tabId: "tab-a", sessionPath: null });

		// Unknown tabs are a no-op.
		pool.noteSessionFile("nope", "/sessions/x.jsonl");
		expect(pool.sessionOwner("/sessions/x.jsonl")).toBeNull();
	});

	it("keeps the acquire-time registration through first attach but drops it on a sessionId change", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/s.jsonl");
		const [a] = sidecars;

		// First attach: the resumed session reports its id — registration kept
		// (this is what lets a background --session tab stay guarded).
		a?.emitSessionInfo({ sessionId: "sess-1", title: "Resumed" });
		expect(pool.sessionOwner("/sessions/s.jsonl")).toEqual({ tabId: "tab-a", winId: 1 });

		// Title-only updates don't touch ownership either.
		a?.emitSessionInfo({ title: "Renamed" });
		expect(pool.sessionOwner("/sessions/s.jsonl")).not.toBeNull();

		// The session under the tab changed (crash-restart into a fresh
		// session, an unobserved switch): the cached file mapping is stale.
		a?.emitSessionInfo({ sessionId: "sess-2" });
		expect(pool.sessionOwner("/sessions/s.jsonl")).toBeNull();
		// …and the renderer's hydrate re-registers the file now attached.
		pool.noteSessionFile("tab-a", "/sessions/s.jsonl");
		expect(pool.sessionOwner("/sessions/s.jsonl")).toEqual({ tabId: "tab-a", winId: 1 });
	});

	it("announces every take and let-go of a session file, a sessionId change's let-go too, and never a repeat", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		let heard = 0;
		pool.onSessionFilesChanged = () => heard++;
		pool.acquire("/a", fw.win, "tab-a", "/sessions/s.jsonl");
		expect(heard).toBe(1);
		const [a] = sidecars;
		a?.emitSessionInfo({ sessionId: "sess-1" });
		pool.noteSessionFile("tab-a", "/sessions/s.jsonl");
		expect(heard).toBe(1);
		// The session under the tab changed: the file is let go before any get_state re-registers one.
		a?.emitSessionInfo({ sessionId: "sess-2" });
		expect(heard).toBe(2);
		pool.noteSessionFile("tab-a", "/sessions/s2.jsonl");
		expect(heard).toBe(3);
		expect(pool.releaseTab("tab-a")).toBe(true);
		expect(heard).toBe(4);
	});

	it("announces exactly once each kind of change to the session files the windows' tabs hold, and nothing for an unchanged set", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		const sets: string[][] = [];
		pool.onSessionFilesChanged = () => sets.push([...pool.windowSessionFiles()].sort());

		// A tab opens a session; a tab with no session yet changes nothing.
		pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
		pool.acquire("/b", fw.win, "tab-b");
		expect(sets).toEqual([["/sessions/a.jsonl"]]);
		// The tab shows its file again: no change.
		pool.noteSessionFile("tab-a", "/sessions/a.jsonl");
		expect(sets).toHaveLength(1);
		// A switch to another session, then the second tab attaching one.
		pool.noteSessionFile("tab-a", "/sessions/a2.jsonl");
		pool.noteSessionFile("tab-b", "/sessions/b.jsonl");
		expect(sets.slice(1)).toEqual([["/sessions/a2.jsonl"], ["/sessions/a2.jsonl", "/sessions/b.jsonl"]]);
		// The session under a tab changes (its file is let go), a tab closes, a window closes.
		sidecars[0]?.emitSessionInfo({ sessionId: "s-1" });
		sidecars[0]?.emitSessionInfo({ sessionId: "s-2" });
		expect(sets.slice(3)).toEqual([["/sessions/b.jsonl"]]);
		expect(pool.releaseTab("tab-b")).toBe(true);
		expect(sets.slice(4)).toEqual([[]]);
		pool.noteSessionFile("tab-a", "/sessions/c.jsonl");
		fw.close();
		expect(sets.slice(5)).toEqual([["/sessions/c.jsonl"], []]);
	});

	// Review M1: a paired device's switch on an idle window tab whose connection wait holds moves its file with no run
	// state change; the resume rules must hear it, or the wait's retry goes into the new session.
	it("tells the resume rules when a held tab's session file moves, though no turn runs", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/s.jsonl");
		const [a] = sidecars;
		a?.emitSessionInfo({ sessionId: "sess-1" });
		let heard = 0;
		pool.onRunningChange = () => heard++;
		pool.noteSessionFile("tab-a", "/sessions/s2.jsonl");
		expect(heard).toBe(0);
		pool.setAwaitingConnection("tab-a", true);
		heard = 0;
		pool.noteSessionFile("tab-a", "/sessions/s3.jsonl");
		expect(heard).toBe(1);
		// A session-id change lets the file go until a get_state names the new one: that is a move too.
		a?.emitSessionInfo({ sessionId: "sess-2" });
		expect(heard).toBe(2);
	});

	it("only the current owner clears a mapping", () => {
		const { pool } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/s.jsonl");
		pool.acquire("/b", fw.win, "tab-b");

		// Last writer wins if two tabs ever report the same file…
		pool.noteSessionFile("tab-b", "/sessions/s.jsonl");
		expect(pool.sessionOwner("/sessions/s.jsonl")).toEqual({ tabId: "tab-b", winId: 1 });

		// …so releasing the FORMER owner must not drop the new registration.
		expect(pool.releaseTab("tab-a")).toBe(true);
		expect(pool.sessionOwner("/sessions/s.jsonl")).toEqual({ tabId: "tab-b", winId: 1 });
	});

	it("foreignSessionOwner blocks only foreign attaches", () => {
		const { pool } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/s.jsonl");
		pool.acquire("/b", fw.win, "tab-b");

		// A different tab's switch_session is blocked — with the owner info the
		// refusal carries for routing.
		expect(pool.foreignSessionOwner("tab-b", "/sessions/s.jsonl")).toEqual({ tabId: "tab-a", winId: 1 });
		// The owner itself re-attaches freely (switch_session onto its own file).
		expect(pool.foreignSessionOwner("tab-a", "/sessions/s.jsonl")).toBeNull();
		// Unowned files are free (first attach).
		expect(pool.foreignSessionOwner("tab-b", "/sessions/other.jsonl")).toBeNull();
		// An untracked issuer is blocked by any owner — the safe direction.
		expect(pool.foreignSessionOwner(null, "/sessions/s.jsonl")).toEqual({ tabId: "tab-a", winId: 1 });
		// Re-attach after release: the mapping is gone, the path is free.
		expect(pool.releaseTab("tab-a")).toBe(true);
		expect(pool.foreignSessionOwner("tab-b", "/sessions/s.jsonl")).toBeNull();
	});

	it("unregisters owners when a window closes", () => {
		const { pool } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/s.jsonl");
		expect(pool.sessionOwner("/sessions/s.jsonl")).not.toBeNull();
		fw.close();
		expect(pool.sessionOwner("/sessions/s.jsonl")).toBeNull();
	});

	it("keys ownership by device + path: the same path on a paired host is another file", async () => {
		const factoryCalls: Array<{ cwd: string; device: string | undefined; tabId: string }> = [];
		const sidecars: FakeSidecar[] = [];
		const pool = new SidecarPool((cwd, _kind, _fresh, device, tabId) => {
			factoryCalls.push({ cwd, device, tabId });
			const sidecar = new FakeSidecar(cwd);
			sidecars.push(sidecar);
			return sidecar as unknown as SidecarLike;
		});
		const fw = fakeWindow(1);
		const path = "/Users/me/.omp/agent/sessions/p/s.jsonl";
		pool.acquire("/a", fw.win, "tab-local", path);
		pool.acquire("/b", fw.win, "tab-remote", path, "agent", undefined, false, false, false, undefined, "host-b");

		// The host's cwd is passed through untouched (it canonicalizes), with the tab id as rtab.
		expect(factoryCalls[1]).toEqual({ cwd: "/b", device: "host-b", tabId: "tab-remote" });
		expect(pool.sessionOwner(path)).toEqual({ tabId: "tab-local", winId: 1 });
		expect(pool.sessionOwner(path, "host-b")).toEqual({ tabId: "tab-remote", winId: 1 });
		expect(pool.sessionOwner(path, "host-c")).toBeNull();
		// Each tab re-attaches its own file freely; neither blocks the other.
		expect(pool.foreignSessionOwner("tab-local", path)).toBeNull();
		expect(pool.foreignSessionOwner("tab-remote", path)).toBeNull();

		// Commands for a device's session go to that device's tab only.
		sidecars[1]?.emitStatus("ready");
		await pool.commandForSession(path, { type: "set_session_name", name: "x", sessionPath: path }, "host-b");
		expect(sidecars[1]?.rpcCommands.map(command => command.type)).toEqual(["set_session_name"]);
		expect(sidecars[0]?.rpcCommands).toEqual([]);

		// A session report on the remote tab registers under its device.
		sidecars[1]?.emitSessionIdentity({ sessionId: "r2", sessionFile: "/Users/me/.omp/agent/sessions/p/t.jsonl" });
		expect(pool.sessionOwner("/Users/me/.omp/agent/sessions/p/t.jsonl")).toBeNull();
		expect(pool.sessionOwner("/Users/me/.omp/agent/sessions/p/t.jsonl", "host-b")).toEqual({
			tabId: "tab-remote",
			winId: 1,
		});

		expect(pool.releaseTab("tab-remote")).toBe(true);
		expect(pool.sessionOwner("/Users/me/.omp/agent/sessions/p/t.jsonl", "host-b")).toBeNull();
		expect(pool.sessionOwner(path)).toEqual({ tabId: "tab-local", winId: 1 });
	});

	it("reports and persists a remote tab's device, and restores it onto that device", () => {
		const devices: Array<string | undefined> = [];
		const pool = new SidecarPool((cwd, _kind, _fresh, device) => {
			devices.push(device);
			return new FakeSidecar(cwd) as unknown as SidecarLike;
		});
		const fw = fakeWindow(1);
		pool.acquire(
			"/host/p",
			fw.win,
			"tab-r",
			"/host/s.jsonl",
			"agent",
			undefined,
			false,
			false,
			false,
			undefined,
			"host-b",
		);
		expect(pool.tabsForWindow(fw.win)[0]).toMatchObject({ tabId: "tab-r", device: "host-b" });
		expect(pool.tabTarget(fw.win, "tab-r")?.device).toBe("host-b");
		const layout = pool.tabLayoutForWindow(fw.win);
		expect(layout?.tabs[0]).toMatchObject({ cwd: "/host/p", sessionPath: "/host/s.jsonl", device: "host-b" });

		// A relaunch restores into a pool where nothing holds the session any more.
		fw.close();
		const restoredWindow = fakeWindow(2);
		if (!layout) throw new Error("expected a layout");
		pool.restoreLayout(restoredWindow.win, layout);
		expect(devices).toEqual(["host-b", "host-b"]);
		expect(pool.sessionOwner("/host/s.jsonl", "host-b")).not.toBeNull();
	});
});

describe("SidecarPool session cwd tracking", () => {
	it("adoptSessionCwd re-roots the tab and pushes the live cwd over TAB_STATUS", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/spawn-a", fw.win, "tab-a");
		fw.sent.length = 0;

		// switch_session re-roots the agent silently; the get_state report moves
		// the tab off its spawn cwd…
		expect(pool.adoptSessionCwd("tab-a", "/live-b")).toBe(true);
		expect(sidecars[0]?.cwd).toBe("/live-b");

		// …and the pushed TAB_STATUS carries the NEW cwd so the renderer's chip
		// stops showing the spawn workspace.
		const pushes = fw.sentTo(IPC_EVENTS.TAB_STATUS);
		expect(pushes).toHaveLength(1);
		expect((pushes[0]!.data as IpcTabStatusPayload).cwd).toBe("/live-b");

		// Same cwd / unknown tab / empty cwd are no-ops (no push, no mutation).
		expect(pool.adoptSessionCwd("tab-a", "/live-b")).toBe(false);
		expect(pool.adoptSessionCwd("nope", "/elsewhere")).toBe(false);
		expect(pool.adoptSessionCwd("tab-a", "")).toBe(false);
		expect(sidecars[0]?.cwd).toBe("/live-b");
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS)).toHaveLength(1);
	});
});

describe("SidecarPool request-origin routing (F-UI-ORIGIN)", () => {
	it("does not retain fire-and-forget extension UI updates", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");

		sidecars[0]?.emitEditorText("update-1");
		expect(fw.sentTo(IPC_EVENTS.EXTENSION_UI)).toHaveLength(1);
		expect(await pool.routeSideChannel("update-1", { type: "extension_ui_response", id: "update-1" })).toBe(false);
	});

	it("routes an extension-ui response to the raising sidecar even after a tab switch", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		const [a, b] = sidecars;

		// Tab A raises the request while active; the dialog is forwarded…
		a?.emitExtensionUi("req-1");
		expect(fw.sentTo(IPC_EVENTS.EXTENSION_UI).map(item => item.data)).toEqual([
			{
				tabId: "tab-a",
				request: {
					type: "extension_ui_request",
					id: "req-1",
					method: "confirm",
					title: "Proceed?",
					message: "ok?",
				},
			},
		]);

		// …the user switches to tab B, THEN the response arrives. It must go to
		// A's sidecar — B never saw the request and would drop/misroute it.
		expect(pool.setActiveTab(fw.win, "tab-b")).toBe(true);
		const response = { type: "extension_ui_response", id: "req-1", confirmed: true };
		expect(await pool.routeSideChannel("req-1", response)).toBe(true);
		expect(a?.sentFrames).toEqual([response]);
		expect(b?.sentFrames).toEqual([]);

		// Final responses consume the route — a repeat id falls back to the caller.
		expect(await pool.routeSideChannel("req-1", response)).toBe(false);
	});

	it("routes identical request ids independently when panes provide their tab owner", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		const [a, b] = sidecars;
		a?.emitExtensionUi("same-id");
		b?.emitExtensionUi("same-id");
		const yes = { type: "extension_ui_response", id: "same-id", confirmed: true };
		const no = { type: "extension_ui_response", id: "same-id", confirmed: false };
		expect(await pool.routeSideChannel("same-id", yes, "tab-a")).toBe(true);
		expect(await pool.routeSideChannel("same-id", no, "tab-b")).toBe(true);
		expect(a?.sentFrames).toEqual([yes]);
		expect(b?.sentFrames).toEqual([no]);
	});

	it("keeps the route when the sidecar cannot take the answer, so the card can be answered again", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		const [a] = sidecars;
		a?.emitExtensionUi("req-offline");
		const response = { type: "extension_ui_response", id: "req-offline", confirmed: true };

		if (a) a.sideChannelError = codedError("remote_offline", "The device running this tab is offline");
		await expect(pool.routeSideChannel("req-offline", response)).rejects.toThrow(/offline/);
		expect(a?.sentFrames).toEqual([]);
		expect(pool.openRequests(fw.win).map(open => open.request.id)).toEqual(["req-offline"]);

		// The link dropped while the answer was on its way: the host never took it, so the route stays too.
		if (a) {
			a.sideChannelError = undefined;
			a.sideChannelRejection = codedError("remote_offline", "The device running this tab is offline");
		}
		await expect(pool.routeSideChannel("req-offline", response)).rejects.toThrow(/offline/);
		expect(pool.openRequests(fw.win).map(open => open.request.id)).toEqual(["req-offline"]);
		expect(a?.sentFrames).toEqual([]);

		// The link is back: the same answer still finds its owner, and only now consumes the route.
		if (a) a.sideChannelRejection = undefined;
		expect(await pool.routeSideChannel("req-offline", response)).toBe(true);
		expect(a?.sentFrames).toEqual([response]);
		expect(await pool.routeSideChannel("req-offline", response)).toBe(false);
	});

	it.each(["delivered", "failed", "withdrawn", "no longer held on host"] as const)(
		"joins a tab during answer delivery without replaying a second question: %s",
		async outcome => {
			const { pool, sidecars } = fakePool();
			const host = fakeWindow(1);
			const phone = fakeWindow(-1);
			pool.acquire("/a", host.win, "tab-a");
			const [a] = sidecars;
			if (!a) throw new Error("Expected the host tab");
			const request = { type: "extension_ui_request", id: "form", method: "form", html: '<input name="color">' };
			a.emit("openAsks", [request]);
			const response = { type: "extension_ui_response", id: "form", data: { color: "blue" } };
			const delivery = Promise.withResolvers<void>();
			vi.spyOn(a, "sendSideChannel").mockReturnValueOnce(delivery.promise);
			const pending = pool.routeSideChannel("form", response, "tab-a", host.win);
			expect(pool.attachViewer(phone.win, "tab-a")).toBe(true);
			const ui = () => phone.sentTo(IPC_EVENTS.EXTENSION_UI).map(item => item.data);
			expect(ui()).toEqual([]);
			expect(pool.openRequests(phone.win)).toEqual([]);

			if (outcome === "delivered") {
				delivery.resolve();
				expect(await pending).toBe(true);
				expect(ui()).toEqual([]);
			} else {
				if (outcome === "withdrawn") a.emitUiRequest({ id: "withdraw", method: "cancel", targetId: "form" });
				if (outcome === "no longer held on host") a.emit("openAsks", []);
				delivery.reject(new Error("not delivered"));
				await expect(pending).rejects.toThrow("not delivered");
				if (outcome === "failed") {
					expect(ui()).toEqual([{ tabId: "tab-a", request, resent: true }]);
					expect(a.sentFrames).toEqual([]);
					expect(await pool.routeSideChannel("form", response, "tab-a", phone.win)).toBe(true);
					expect(a.sentFrames).toEqual([response]);
				} else {
					expect(ui()).toEqual([
						{
							tabId: "tab-a",
							request: {
								type: "extension_ui_request",
								id: outcome === "withdrawn" ? "withdraw" : "withdrawn:form",
								method: "cancel",
								targetId: "form",
							},
						},
					]);
				}
			}
			expect(pool.openRequests(phone.win)).toEqual([]);
		},
	);

	it("fails host-uri requests on the raising sidecar instead of forwarding them, a hidden tab's too", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		const [a, b] = sidecars;
		const refusal = (id: string) => ({
			type: "host_uri_result",
			id,
			isError: true,
			error: "Momo serves no host URI for https://example.com",
		});

		a?.emitHostUriRequest("uri-1");
		expect(a?.sentFrames).toEqual([refusal("uri-1")]);
		expect(b?.sentFrames).toEqual([]);
		expect(await pool.routeSideChannel("uri-1", { type: "host_uri_result", id: "uri-1" })).toBe(false);
		// A background tab's omp waits on its read as much as a shown one's (a host re-sends it when the tab attaches).
		b?.emitHostUriRequest("uri-2");
		expect(b?.sentFrames).toEqual([refusal("uri-2")]);
	});

	it("answers host tools through the executor without tracking a route", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		const [a] = sidecars;
		pool.hostToolExecutor = (sidecar, request) => {
			sidecar.sendSideChannel({ type: "host_tool_result", id: request.id, result: "inline" });
		};

		a?.emitHostToolCall("tool-inline");
		expect(a?.sentFrames).toEqual([{ type: "host_tool_result", id: "tool-inline", result: "inline" }]);
		expect(await pool.routeSideChannel("tool-inline", { type: "host_tool_result", id: "tool-inline" })).toBe(false);
	});

	it("answers every tab's host tools, shown or hidden, naming the calling tab", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		const [a, b] = sidecars;
		const calls: string[] = [];
		pool.hostToolExecutor = (_sidecar, request, tab) => calls.push(`${tab.tabId}:${request.id}`);
		a?.emitHostToolCall("one");
		b?.emitHostToolCall("two");
		expect(calls).toEqual(["tab-a:one", "tab-b:two"]);
	});

	it("never takes a bot call source from a tool's request body or a remote sidecar", () => {
		const { pool, sidecars } = fakePool();
		const { win } = fakeWindow(1);
		pool.acquire("/bot", win, "local");
		pool.acquire("/bot", win, "remote", undefined, "agent", undefined, true, false, false, undefined, "peer");
		const [local, remote] = sidecars;
		const checked = { recheck: async () => "bot-a" };
		const frame = { type: "host_tool_call", id: "call", toolName: "momo_sessions", botSource: checked };
		const sources: unknown[] = [];
		pool.hostToolExecutor = (_sidecar, _frame, _tab, source) => sources.push(source);
		local?.emit("hostToolCall", frame);
		local?.emit("hostToolCall", frame, checked);
		remote?.emit("hostToolCall", frame, checked);
		expect(sources).toEqual([undefined, checked, undefined]);
	});

	it("drops pending routes when the owning tab is released", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		const [a, b] = sidecars;

		a?.emitExtensionUi("req-doomed");
		expect(pool.releaseTab("tab-a")).toBe(true);
		// A late response falls back instead of writing to a disposed sidecar.
		expect(await pool.routeSideChannel("req-doomed", { type: "extension_ui_response", id: "req-doomed" })).toBe(
			false,
		);
		expect(a?.sentFrames).toEqual([]);
		expect(b?.sentFrames).toEqual([]);
	});
});

describe("SidecarPool quit inventory", () => {
	it("reports every live tab's in-flight run across windows and drops released tabs", () => {
		const { pool, sidecars } = fakePool();
		const first = fakeWindow(1);
		const second = fakeWindow(2);
		pool.acquire("/a", first.win, "tab-a");
		pool.acquire("/b", second.win, "tab-b");
		pool.acquire("/c", second.win, "tab-c");
		const [a, b, c] = sidecars;

		// Nothing running yet: ⌘Q must not ask.
		expect(pool.tabInventory()).toEqual([
			{ windowId: 1, tabId: "tab-a", inFlight: false },
			{ windowId: 2, tabId: "tab-b", inFlight: false },
			{ windowId: 2, tabId: "tab-c", inFlight: false },
		]);

		// A background window's run counts the same as the active one's, and an
		// automatic compaction is work too.
		a?.emitAgentEvents(["agent_start"]);
		c?.emitAgentEvents(["auto_compaction_start"]);
		expect(pool.tabInventory().filter(entry => entry.inFlight)).toEqual([
			{ windowId: 1, tabId: "tab-a", inFlight: true },
			{ windowId: 2, tabId: "tab-c", inFlight: true },
		]);

		// A closed tab leaves the inventory; the guard must not ask about work
		// that no longer exists.
		b?.emitAgentEvents(["agent_end"]);
		expect(pool.releaseTab("tab-b")).toBe(true);
		expect(pool.tabInventory().map(entry => entry.tabId)).toEqual(["tab-a", "tab-c"]);
	});
});

describe("SidecarPool background tabs", () => {
	it("delivers worktree admission to the background tab's window but not to an unrelated window", () => {
		const { pool, sidecars } = fakePool();
		const owner = fakeWindow(1);
		const other = fakeWindow(2);
		pool.acquire("/a", owner.win, "tab-a");
		pool.acquire("/b", owner.win, "tab-b");
		pool.acquire("/c", other.win, "tab-c");
		const frame = { requestId: "new-task", step: "create", wait: { reason: "slots" } };
		sidecars[1]?.emit("worktreeWait", frame);
		expect(owner.sentTo(IPC_EVENTS.WORKTREE_WAIT).map(entry => entry.data)).toEqual([frame]);
		expect(other.sentTo(IPC_EVENTS.WORKTREE_WAIT)).toEqual([]);
	});

	it("forwards a background tab's extension UI to its tab and routes the answer back", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		const [a, b] = sidecars;

		// tab-b was never shown, yet its agent blocks on an ask and publishes a widget.
		b?.emitUiRequest({ id: "ask-b", method: "ask", title: "Which one?", questions: [] });
		b?.emitUiRequest({ id: "widget-b", method: "setWidget", widgetKey: "next-prompt", widgetLines: ["hi"] });
		expect(fw.sentTo(IPC_EVENTS.EXTENSION_UI).map(item => item.data)).toMatchObject([
			{ tabId: "tab-b", request: { id: "ask-b", method: "ask" } },
			{ tabId: "tab-b", request: { id: "widget-b", method: "setWidget" } },
		]);

		const response = { type: "extension_ui_response", id: "ask-b", cancelled: true };
		expect(await pool.routeSideChannel("ask-b", response)).toBe(true);
		expect(b?.sentFrames).toEqual([response]);
		expect(a?.sentFrames).toEqual([]);
	});

	// 6 Nov 2026, the owner: a background session's sidebar chip stayed stale until clicked. Stock omp starts with its
	// subagent stream off and writes no lifecycle frame until asked, and only a window that shows a tab asked: a tab
	// opened in the background (momo_session_open), or woken there, never told the sidebar its subagents.
	it("asks a tab's omp for subagent frames whenever it is ready, shown or not, so its row hears them", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		const b = sidecars[1];
		b?.emitStatus("ready");
		expect(b?.subagentLevels).toEqual(["progress"]);
		// A restarted omp starts with the stream off again.
		b?.emitStatus("restarting");
		b?.emitStatus("ready");
		expect(b?.subagentLevels).toEqual(["progress", "progress"]);
	});

	// The same report: a background session's row kept its waiting mark after an agent (`momo_session_answer`) or
	// Autopilot answered its question, until a click re-read the open asks. No window answered, so none was told.
	it("closes an ask an agent answered in every window that holds the tab", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		const b = sidecars[1];
		b?.emitUiRequest({ id: "ask-b", method: "select", title: "Allow?", options: ["Yes", "No"] });
		fw.sent.length = 0;
		expect(
			await pool.routeSideChannel("ask-b", { type: "extension_ui_response", id: "ask-b", value: "No" }, "tab-b"),
		).toBe(true);
		expect(fw.sentTo(IPC_EVENTS.EXTENSION_UI).map(item => item.data)).toEqual([
			{
				tabId: "tab-b",
				request: { type: "extension_ui_request", id: "answered:ask-b", method: "cancel", targetId: "ask-b" },
				answeredElsewhere: true,
			},
		]);
		expect(pool.openRequests(fw.win)).toEqual([]);
	});

	it("forgets a request omp cancelled and forwards the cancel to the tab", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		const b = sidecars[1];

		b?.emitUiRequest({ id: "confirm-b", method: "confirm", title: "Go?", message: "?" });
		b?.emitUiRequest({ id: "cancel-1", method: "cancel", targetId: "confirm-b" });
		expect(fw.sentTo(IPC_EVENTS.EXTENSION_UI).at(-1)?.data).toMatchObject({
			tabId: "tab-b",
			request: { method: "cancel", targetId: "confirm-b" },
		});
		// A late answer no longer has a live request to reach.
		expect(await pool.routeSideChannel("confirm-b", { type: "extension_ui_response", id: "confirm-b" })).toBe(false);
		expect(b?.sentFrames).toEqual([]);
	});

	it("lists the asks and approvals still open for a window that reloaded, until they are answered or withdrawn", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		const other = fakeWindow(2);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", other.win, "tab-b");
		const [a, b] = sidecars;

		a?.emitUiRequest({ id: "ask-a", method: "ask", title: "Which one?", questions: [] });
		a?.emitUiRequest({ id: "confirm-a", method: "confirm", title: "Go?", message: "?" });
		a?.emitUiRequest({ id: "widget-a", method: "setWidget", widgetKey: "next-prompt", widgetLines: ["hi"] });
		b?.emitUiRequest({ id: "ask-b", method: "ask", title: "Elsewhere?", questions: [] });
		expect(pool.openRequests(fw.win).map(open => [open.tabId, open.request.id])).toEqual([
			["tab-a", "ask-a"],
			["tab-a", "confirm-a"],
		]);

		await pool.routeSideChannel("ask-a", { type: "extension_ui_response", id: "ask-a", cancelled: true });
		a?.emitUiRequest({ id: "cancel-1", method: "cancel", targetId: "confirm-a" });
		expect(pool.openRequests(fw.win)).toEqual([]);
		expect(pool.openRequests(other.win).map(open => open.request.id)).toEqual(["ask-b"]);
	});

	it("keeps a tab's status texts, widgets and title for a window that loaded late: no later frame repeats them", () => {
		// Nightly 39539556435 (extension-ui-rpc): a status set before the page's listener existed was gone for good,
		// while the one set 24 ms later showed. A reloaded window, a new window or a phone loses them the same way.
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		const [a] = sidecars;
		a?.emitUiRequest({ id: "s1", method: "setStatus", statusKey: "b-tests", statusText: "128 tests" });
		a?.emitUiRequest({ id: "s2", method: "setStatus", statusKey: "a-index", statusText: "Indexer ready" });
		a?.emitUiRequest({ id: "s3", method: "setStatus", statusKey: "gone", statusText: "x" });
		a?.emitUiRequest({ id: "s4", method: "setStatus", statusKey: "gone" });
		a?.emitUiRequest({ id: "w1", method: "setWidget", widgetKey: "review", widgetLines: ["2 files"] });
		a?.emitUiRequest({ id: "t1", method: "setTitle", title: "First" });
		a?.emitUiRequest({ id: "t2", method: "setTitle", title: "Fixture title" });
		a?.emitUiRequest({ id: "c1", method: "confirm", title: "Go?", message: "?" });
		const shown = (win = fw.win) =>
			pool.extensionUiState(win).map(({ tabId, request }) => {
				const { id: _id, type: _type, ...rest } = request as ExtensionUIRequest & { id: string };
				return [tabId, rest];
			});
		expect(shown()).toEqual([
			["tab-a", { method: "setStatus", statusKey: "b-tests", statusText: "128 tests" }],
			["tab-a", { method: "setStatus", statusKey: "a-index", statusText: "Indexer ready" }],
			["tab-a", { method: "setWidget", widgetKey: "review", widgetLines: ["2 files"] }],
			["tab-a", { method: "setTitle", title: "Fixture title" }],
		]);
		// Another window's page gets none of them.
		expect(pool.extensionUiState(fakeWindow(2).win)).toEqual([]);
		// A new omp never set them: they go with the old one.
		a?.emitStatus("starting");
		expect(shown()).toEqual([]);
	});

	it("marks a provider sign-in's own requests, so a reloaded window gives them back to its login panel", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		const [a] = sidecars;
		pool.noteSignIn("tab-a", true);
		a?.emitUiRequest({ id: "url", method: "open_url", url: "https://claude.ai/oauth" });
		a?.emitUiRequest({ id: "paste", method: "input", title: "Paste the authorization code" });
		// Not a kind stock's login sends: an ordinary card even now.
		a?.emitUiRequest({ id: "ask", method: "confirm", title: "Go?", message: "?" });
		pool.noteSignIn("tab-a", false);
		// After the sign-in, a paste is the chat's again (an MCP server's sign-in).
		a?.emitUiRequest({ id: "mcp", method: "input", title: "Token" });
		expect(pool.openRequests(fw.win).map(open => [open.request.id, open.signIn !== undefined])).toEqual([
			["url", true],
			["paste", true],
			["ask", false],
			["mcp", false],
		]);
	});

	it("marks a sign-in's requests on the live frame and on a re-attach's re-send, and tells the page when the sign-in ends", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		const a = sidecars[0];
		if (!a) throw new Error("expected a sidecar");
		// The re-attach's list replaces the open set, so the gone ones' cards close with a `cancel`; those are not under test.
		const sent = () =>
			fw
				.sentTo(IPC_EVENTS.EXTENSION_UI)
				.map(item => item.data as IpcExtensionUiPayload)
				.filter(frame => frame.request.method !== "cancel");
		const paste = {
			type: "extension_ui_request",
			id: "paste",
			method: "input",
			title: "Paste the authorization code",
		};
		const mcp = { type: "extension_ui_request", id: "mcp", method: "input", title: "Token" };
		const url = "https://claude.ai/oauth";

		pool.noteSignIn("tab-a", true, { providerId: "anthropic" });
		a.emitUiRequest({ id: "url", method: "open_url", url, launchUrl: "http://localhost:1455/launch" });
		a.emitUiRequest({ id: "paste", method: "input", title: paste.title });
		a.emitUiRequest({ id: "ask", method: "confirm", title: "Go?", message: "?" });
		const link = pool.openRequests(fw.win)[0]?.request;
		expect(sent()).toMatchObject([
			{ request: { id: "url" }, signIn: { active: true, providerId: "anthropic", link } },
			{ request: { id: "paste" }, signIn: { active: true, providerId: "anthropic", link } },
			{ request: { id: "ask" } },
		]);
		expect(sent()[2]).not.toHaveProperty("signIn");

		// A re-attach re-sends the paste while `login` still runs: the page gets it as the panel's.
		fw.sent.length = 0;
		a.emit("openAsks", [paste]);
		expect(sent()).toMatchObject([{ request: { id: "paste" }, signIn: { active: true, providerId: "anthropic" } }]);

		// `login` answers: a page that took it over is told, with the outcome.
		pool.noteSignIn("tab-a", false, { providerId: "anthropic", error: "denied" });
		expect(fw.sentTo(IPC_EVENTS.SIGN_IN_ENDED).map(item => item.data)).toEqual([
			{ tabId: "tab-a", providerId: "anthropic", error: "denied" },
		]);

		// The leftover paste is still the panel's (answered `cancelled`); a later paste is the chat's.
		fw.sent.length = 0;
		a.emit("openAsks", [paste, mcp]);
		expect(sent()).toMatchObject([
			{ request: { id: "paste" }, signIn: { active: false, providerId: null } },
			{ request: { id: "mcp" } },
		]);
		expect(sent()[0]).not.toHaveProperty("signIn.link");
		expect(sent()[1]).not.toHaveProperty("signIn");
	});

	it("follows the sign-ins a paired host reports: its re-sent code paste stays the panel's while the host's login runs", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		const a = sidecars[0];
		if (!a) throw new Error("expected a sidecar");
		const paste = {
			type: "extension_ui_request",
			id: "paste",
			method: "input",
			title: "Paste the authorization code",
		};
		const frames = () =>
			fw
				.sentTo(IPC_EVENTS.EXTENSION_UI)
				.map(item => item.data as IpcExtensionUiPayload)
				.filter(frame => frame.request.method !== "cancel");
		const ended = () => fw.sentTo(IPC_EVENTS.SIGN_IN_ENDED).map(item => item.data);

		// This window's `login` call failed with the link, but the host's login runs on: it says so on re-attach.
		pool.noteSignIn("tab-a", true, { providerId: "anthropic" });
		pool.noteSignIn("tab-a", false, { providerId: "anthropic", error: "offline" });
		expect(ended()).toHaveLength(1);
		fw.sent.length = 0;
		a.emit("signIn", { active: ["anthropic"] });
		a.emit("openAsks", [paste]);
		expect(frames()).toMatchObject([{ request: { id: "paste" }, signIn: { active: true, providerId: "anthropic" } }]);
		expect(ended()).toEqual([]);
		expect(pool.openRequests(fw.win)[0]?.signIn).toMatchObject({ active: true, providerId: "anthropic" });

		// The host's login answers: the page that took it over learns the outcome.
		a.emit("signIn", { active: [], ended: { providerId: "anthropic", error: null } });
		expect(ended()).toEqual([{ tabId: "tab-a", providerId: "anthropic", error: null }]);
		expect(pool.openRequests(fw.win)[0]?.signIn).toMatchObject({ active: false });

		// An end that happened while the link was down shows only as the list shrinking: outcome unseen.
		fw.sent.length = 0;
		a.emit("signIn", { active: ["anthropic"] });
		a.emit("signIn", { active: [] });
		expect(ended()).toEqual([{ tabId: "tab-a", providerId: "anthropic" }]);

		// A local `login` still in flight keeps the tab's sign-in running whatever the host says.
		fw.sent.length = 0;
		pool.noteSignIn("tab-a", true, { providerId: "anthropic" });
		a.emit("signIn", { active: ["anthropic"] });
		a.emit("signIn", { active: [], ended: { providerId: "anthropic", error: "denied" } });
		expect(ended()).toEqual([]);
		pool.noteSignIn("tab-a", false, { providerId: "anthropic", error: "denied" });
		expect(ended()).toEqual([{ tabId: "tab-a", providerId: "anthropic", error: "denied" }]);
	});

	it("drops a paired host's sign-ins when the host reports its omp gone, so the next omp's asks are chat cards again", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		const a = sidecars[0];
		if (!a) throw new Error("expected a sidecar");
		a.emitStatus("ready");
		a.emit("signIn", { active: ["anthropic"] });

		// A link blip is not the host's omp leaving: its login may still run.
		a.emitLinkStatus("error");
		a.emitLinkStatus("starting");
		expect(fw.sentTo(IPC_EVENTS.SIGN_IN_ENDED)).toEqual([]);

		// The host reports a new omp (the old tab closed after its grace, or the host restarted): that
		// omp's logins died with it, and the outcome went unseen.
		a.emitStatus("starting");
		expect(fw.sentTo(IPC_EVENTS.SIGN_IN_ENDED).map(item => item.data)).toEqual([
			{ tabId: "tab-a", providerId: "anthropic" },
		]);
		a.emitStatus("ready");
		a.emitUiRequest({ id: "ask", method: "input", title: "Which branch?" });
		expect(pool.openRequests(fw.win)).toEqual([{ tabId: "tab-a", request: expect.objectContaining({ id: "ask" }) }]);
	});

	it("reports how a background run ended so the renderer can tell failure from success", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		const b = sidecars[1];
		b?.emitStatus("ready");
		const lastFor = () => fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data as IpcTabStatusPayload;

		b?.emitEvents([{ type: "agent_start" }]);
		expect(lastFor()).toMatchObject({ tabId: "tab-b", status: "running" });
		expect(lastFor().lastRun).toBeUndefined();
		b?.emitEvents([
			{
				type: "agent_end",
				messages: [{ role: "assistant", content: [], stopReason: "error", errorMessage: "rate limited" }],
			},
		]);
		expect(lastFor()).toMatchObject({
			tabId: "tab-b",
			status: "ready",
			lastRun: { stopReason: "error", errorMessage: "rate limited" },
		});

		// A new run clears the previous outcome; a clean finish reports "stop".
		b?.emitEvents([{ type: "agent_start" }]);
		expect(lastFor().lastRun).toBeUndefined();
		b?.emitEvents([{ type: "agent_end", messages: [{ role: "assistant", content: [], stopReason: "stop" }] }]);
		expect(lastFor()).toMatchObject({ status: "ready", lastRun: { stopReason: "stop" } });

		// A reply's text rides along for the completion banner, capped.
		b?.emitEvents([{ type: "agent_start" }]);
		b?.emitEvents([
			{
				type: "agent_end",
				messages: [
					{
						role: "assistant",
						content: [
							{ type: "thinking", thinking: "plan" },
							{ type: "text", text: "## Done\n\nFixed the parser." },
							{ type: "text", text: "x".repeat(5000) },
						],
						stopReason: "stop",
					},
				],
			},
		]);
		const reply = lastFor().lastRun?.reply ?? "";
		expect(reply.startsWith("## Done\n\nFixed the parser.\nxxx")).toBe(true);
		expect(reply).toHaveLength(4000);
	});

	it("keeps a retry saga running until its auto_retry_end decides the outcome", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		const a = sidecars[0];
		a?.emitStatus("ready");
		const lastFor = () => fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data as IpcTabStatusPayload;

		a?.emitEvents([{ type: "agent_start" }]);
		a?.emitEvents([{ type: "auto_retry_start", attempt: 1, maxAttempts: 3, delayMs: 10, errorMessage: "529" }]);
		// The saga's coalesced agent_end is not the end of the run yet.
		a?.emitEvents([{ type: "agent_end", messages: [{ role: "assistant", content: [], stopReason: "error" }] }]);
		expect(lastFor().status).toBe("running");

		a?.emitEvents([{ type: "auto_retry_end", success: false, attempt: 3, finalError: "overloaded" }]);
		expect(lastFor()).toMatchObject({
			status: "ready",
			lastRun: { stopReason: "error", errorMessage: "overloaded" },
		});
	});

	it("puts the open retry saga on the tab's status from its auto_retry_start until stock closes it", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		const a = sidecars[0];
		a?.emitStatus("ready");
		const statuses = () => fw.sentTo(IPC_EVENTS.TAB_STATUS).map(entry => entry.data as IpcTabStatusPayload);
		const saga = { attempt: 1, maxAttempts: 3, delayMs: 10, errorMessage: "socket closed" };

		a?.emitEvents([{ type: "agent_start" }]);
		// A background tab hears only its status: the saga is news there even though the run stays busy.
		const before = statuses().length;
		a?.emitEvents([{ type: "auto_retry_start", ...saga }]);
		expect(statuses()).toHaveLength(before + 1);
		expect(statuses().at(-1)).toMatchObject({ status: "running", retrySaga: saga });
		expect(statuses().at(-1)?.retrySaga?.startedAt).toBeTypeOf("number");
		// Stock's backoff ends: the coalesced agent_end and the retried request's agent_start stay inside the saga.
		a?.emitEvents([{ type: "agent_end", messages: [], isTerminal: false }, { type: "agent_start" }]);
		expect(statuses().at(-1)).toMatchObject({ status: "running", retrySaga: saga });

		// The retried answer settled: stock closes the saga, and the turn goes on to its own end.
		a?.emitEvents([{ type: "auto_retry_end", success: true, attempt: 1 }]);
		expect(statuses().at(-1)?.status).toBe("running");
		expect(statuses().at(-1)).not.toHaveProperty("retrySaga");
		a?.emitEvents([{ type: "agent_end", messages: [] }]);
		expect(statuses().at(-1)?.status).toBe("ready");
		expect(pool.tabsForWindow(fw.win).find(tab => tab.tabId === "tab-a")).not.toHaveProperty("retrySaga");
	});

	describe("resume facts (turn-resume.ts)", () => {
		it("reports a running turn, an open ask, Stop, and the waiting-for-connection state per tab", async () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			const a = sidecars[0];
			a?.emitStatus("ready");
			const changes = vi.fn();
			pool.onRunningChange = changes;
			const factA = () => pool.resumeFacts().find(fact => fact.tabId === "tab-a");

			expect(factA()).toMatchObject({ sessionFile: "/sessions/a.jsonl", running: false, awaitingUi: false });

			a?.emitEvents([{ type: "agent_start" }]);
			expect(factA()).toMatchObject({ running: true, stopped: false });

			// An ask raises a blocking request: the tab says so, and the resume rules hear of it.
			changes.mockClear();
			a?.emitUiRequest({ id: "ask-1", method: "ask", title: "Which?", questions: [] });
			expect(factA()?.awaitingUi).toBe(true);
			expect(changes).toHaveBeenCalled();
			changes.mockClear();
			await pool.routeSideChannel("ask-1", { type: "extension_ui_response", id: "ask-1" });
			expect(factA()?.awaitingUi).toBe(false);
			expect(changes).toHaveBeenCalled();

			// Stop is remembered until the next run starts.
			pool.noteStopped("tab-a");
			expect(factA()?.stopped).toBe(true);
			a?.emitEvents([{ type: "agent_end", messages: [{ role: "assistant", content: [], stopReason: "aborted" }] }]);
			a?.emitEvents([{ type: "agent_start" }]);
			expect(factA()?.stopped).toBe(false);

			pool.setAwaitingConnection("tab-a", true);
			expect(factA()?.awaitingConnection).toBe(true);
			expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({
				tabId: "tab-a",
				awaitingConnection: true,
			});
			pool.setAwaitingConnection("tab-a", false);
			expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).not.toHaveProperty("awaitingConnection");
		});

		it("says when a session's goal is active, idle between its turns too, and tells the resume rules when it changes", () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			const a = sidecars[0];
			a?.emitStatus("ready");
			const changes = vi.fn();
			pool.onRunningChange = changes;
			const factA = () => pool.resumeFacts().find(fact => fact.tabId === "tab-a");
			expect(factA()?.goalActive).toBeUndefined();
			a?.emitEvents([{ type: "goal_updated", goal: { status: "active", objective: "ship it" } }]);
			expect(factA()).toMatchObject({ running: false, goalActive: true });
			expect(changes).toHaveBeenCalled();
			changes.mockClear();
			a?.emitEvents([{ type: "goal_updated", goal: { status: "paused", objective: "ship it" } }]);
			expect(factA()?.goalActive).toBeUndefined();
			expect(changes).toHaveBeenCalled();
		});

		it("hands the resume rules one outcome object per finished run, however often the facts are read", () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			const a = sidecars[0];
			a?.emitStatus("ready");
			const outcome = () => pool.resumeFacts().find(fact => fact.tabId === "tab-a")?.lastRun;
			const failed = [
				{ role: "assistant", content: [], stopReason: "error", errorMessage: "fetch failed: other side closed" },
			];

			a?.emitEvents([{ type: "agent_start" }]);
			a?.emitEvents([{ type: "agent_end", messages: failed }]);
			const first = outcome();
			expect(first).toEqual({
				id: expect.any(Number),
				stopReason: "error",
				errorMessage: "fetch failed: other side closed",
			});
			// The rules judge an outcome once and end a hold when another one shows: a fresh parse must not read as another run.
			expect(outcome()).toBe(first);

			// The same words after a new run are another outcome.
			a?.emitEvents([{ type: "agent_start" }]);
			expect(outcome()).toBeUndefined();
			a?.emitEvents([{ type: "agent_end", messages: failed }]);
			expect(outcome()).not.toBe(first);
		});

		it("gives the summary builder a facts source per window tab with a session file, and follows each tab's omp", async () => {
			const { pool, sidecars } = fakePool();
			const track = vi.fn();
			pool.summaries = { track, changed: vi.fn() };
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			pool.acquire("/b", fw.win, "tab-b");
			const a = sidecars[0];
			a?.emitStatus("ready");
			sidecars[1]?.emitStatus("ready");
			expect(track.mock.calls.map(call => call[0])).toEqual(sidecars);
			const factsOf = (tabId: string) => {
				const source = pool.summarySources().find(entry => entry.sidecar === sidecars[tabId === "tab-a" ? 0 : 1]);
				return source?.facts();
			};
			// A tab whose omp has named no file yet (a first turn stock has not written) is summarized under its tab, so
			// its row (a live row of that tab) reads the one source too: running, with its subagents.
			sidecars[1]?.emitAgentEvents(["agent_start"]);
			expect(factsOf("tab-b")).toMatchObject({ sessionPath: unsavedSessionKey("tab-b"), status: "running" });

			expect(factsOf("tab-a")).toMatchObject({
				sessionPath: "/sessions/a.jsonl",
				tabId: "tab-a",
				cwd: "/a",
				kind: "agent",
				status: "ready",
			});
			a?.emitAgentEvents(["agent_start"]);
			expect(factsOf("tab-a")).toMatchObject({ status: "running", since: expect.any(Number) });
			expect(factsOf("tab-a")).not.toHaveProperty("settling");
			a?.emitUiRequest({ id: "ask-1", method: "confirm", title: "Deploy?", message: "" });
			expect(factsOf("tab-a")).toMatchObject({ status: "running", ask: "input" });
			await pool.routeSideChannel("ask-1", { type: "extension_ui_response", id: "ask-1", confirmed: true });
			expect(factsOf("tab-a")).not.toHaveProperty("ask");
			a?.emitAgentEvents(["agent_end"]);
			a?.emit("promptResult", { type: "prompt_result", sessionSettled: false });
			expect(factsOf("tab-a")).toMatchObject({ status: "running", settling: true });
			a?.emit("sessionSettled", { type: "session_settled" });
			expect(factsOf("tab-a")).toMatchObject({ status: "ready" });
			expect(factsOf("tab-a")).not.toHaveProperty("settling");
		});

		it("summarizes every open request by id, age and headline, never input values, HTML or sign-in traffic", () => {
			const { pool, sidecars } = fakePool();
			pool.acquire("/a", fakeWindow(1).win, "tab-a", "/sessions/a.jsonl");
			const a = sidecars[0];
			a?.emitStatus("ready");
			a?.emitUiRequest({ id: "i", method: "input", title: "Region?", placeholder: "private" });
			a?.emitUiRequest({ id: "e", method: "editor", title: "Message?", prefill: "private" });
			a?.emitUiRequest({ id: "f", method: "form", html: "<input value='private'>" });
			a?.emitUiRequest({
				id: "a",
				method: "select",
				title: "Allow tool: bash\nprivate",
				options: ["Approve", "Deny"],
			});
			pool.noteSignIn("tab-a", true);
			a?.emitUiRequest({ id: "login", method: "input", title: "Paste private code" });
			pool.noteSignIn("tab-a", false);
			const facts = pool.summarySources()[0]?.facts();
			expect(facts?.ask).toBe("approval");
			expect(facts?.requests).toEqual([
				{ id: "i", kind: "input", askedAt: expect.any(Number), label: "Region?" },
				{ id: "e", kind: "input", askedAt: expect.any(Number), label: "Message?" },
				{ id: "f", kind: "input", askedAt: expect.any(Number), label: "" },
				{ id: "a", kind: "approval", askedAt: expect.any(Number), label: "Allow tool: bash" },
			]);
		});

		it("lists a tab its relaunch restored asleep in the summaries, running once the resume's continued turn runs, and announces it", () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			const announced = vi.fn();
			pool.onRunningChange = announced;
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl", "agent", undefined, false, false, true);
			const facts = () => pool.summarySources()[0]?.facts();
			expect(facts()).toMatchObject({ status: "asleep" });

			// TurnResume starts the deferred tab and continues its turn (index.ts announces each change).
			pool.startTab("tab-a");
			sidecars[0]?.emitStatus("ready");
			sidecars[0]?.emitAgentEvents(["agent_start"]);
			expect(facts()).toMatchObject({ status: "running" });
			expect(announced).toHaveBeenCalled();
		});

		it("keeps the running turn and its open ask when Windows ended the session under omp", async () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			const a = sidecars[0];
			a?.emitStatus("ready");
			a?.emitEvents([{ type: "agent_start" }]);
			a?.emitUiRequest({ id: "ask-1", method: "ask", title: "Which?", questions: [] });
			const fact = () => pool.resumeFacts().find(entry => entry.tabId === "tab-a");

			// The OS killed omp: the next launch continues this turn, so the marker's inputs stay as they were.
			a?.emit("status", { status: "exited", cwd: "/a", sessionEnded: true });
			expect(fact()).toMatchObject({ running: true, awaitingUi: true });

			// Any other exit still ends the run and its asks.
			a?.emit("status", { status: "restarting", cwd: "/a" });
			expect(fact()).toMatchObject({ running: false, awaitingUi: false });
		});

		it("tells every window a session another omp holds is a wait: TAB_STATUS and the tab list carry it until it opens", () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			const a = sidecars[0];
			const listed = () => pool.tabsForWindow(fw.win).find(tab => tab.tabId === "tab-a");

			a?.emit("status", { status: "error", cwd: "/a", message: "still open in another omp", sessionHeld: true });
			expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({ status: "error", sessionHeld: true });
			expect(listed()?.sessionHeld).toBe(true);

			// Any other failure is one, and the session opening ends the wait.
			a?.emit("status", { status: "error", cwd: "/a", message: "crashed" });
			expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).not.toHaveProperty("sessionHeld");
			a?.emit("status", { status: "error", cwd: "/a", sessionHeld: true });
			a?.emitStatus("ready");
			expect(listed()).not.toHaveProperty("sessionHeld");
		});

		it("lists why a tab's omp failed with its status, for every window's banner and its summary, until it is back up", () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			const a = sidecars[0];
			const listed = () => pool.tabsForWindow(fw.win).find(tab => tab.tabId === "tab-a");
			// The summary every row and momo_sessions read says what the banner says, from the same status.
			const summary = () => pool.summarySources()[0]?.facts();

			a?.emit("status", {
				status: "restarting",
				cwd: "/a",
				message: "omp crashed",
				restart: { attempt: 1, maxAttempts: 3 },
			});
			expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({
				status: "restarting",
				message: "omp crashed",
				restart: { attempt: 1, maxAttempts: 3 },
			});
			expect(summary()).toMatchObject({
				status: "restarting",
				failure: { message: "omp crashed", restart: { attempt: 1, maxAttempts: 3 } },
			});
			a?.emit("status", { status: "error", cwd: "/a", message: "omp 18.0 is too old" });
			expect(listed()).toMatchObject({ status: "error", message: "omp 18.0 is too old" });
			expect(listed()).not.toHaveProperty("restart");
			expect(summary()?.failure).toEqual({ message: "omp 18.0 is too old" });
			a?.emitStatus("ready");
			expect(listed()).not.toHaveProperty("message");
			expect(summary()).not.toHaveProperty("failure");
		});

		it("tells every window a queued or slow start is still waited for, with a slow omp's stderr tail, until it answers", () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			const a = sidecars[0];
			const listed = () => pool.tabsForWindow(fw.win).find(tab => tab.tabId === "tab-a");

			// Waiting its turn in the start queue: every window and the summary every title bar and row reads say so.
			a?.emit("status", { status: "starting", cwd: "/a", queued: true });
			expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({ status: "starting", queued: true });
			expect(pool.summarySources()[0]?.facts()).toMatchObject({ status: "starting", queued: true });
			a?.emit("status", { status: "starting", cwd: "/a" });
			expect(listed()).not.toHaveProperty("queued");
			a?.emit("status", { status: "starting", cwd: "/a", slow: true, message: "loading models" });
			expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({
				status: "starting",
				slow: true,
				message: "loading models",
			});
			// No failure: the summaries every row reads see a start, nothing failed.
			expect(pool.summarySources()[0]?.facts()).not.toHaveProperty("failure");
			a?.emitStatus("ready");
			expect(listed()).not.toHaveProperty("slow");
			expect(listed()).not.toHaveProperty("message");
		});

		it("holds a scheduled retry in main: TAB_STATUS pushes it, GET_TABS re-reads it after a reload, and clearing removes it", () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			sidecars[0]?.emitStatus("ready");
			const retry = { at: 31_000, attempt: 1 };

			pool.setScheduledRetry("tab-a", retry);
			expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({ tabId: "tab-a", scheduledRetry: retry });
			// A renderer that reloads asks for the window's tabs again.
			expect(pool.tabsForWindow(fw.win).find(tab => tab.tabId === "tab-a")?.scheduledRetry).toEqual(retry);

			pool.setScheduledRetry("tab-a", undefined);
			expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).not.toHaveProperty("scheduledRetry");
			expect(pool.tabsForWindow(fw.win).find(tab => tab.tabId === "tab-a")).not.toHaveProperty("scheduledRetry");
			// An unknown tab is ignored.
			expect(() => pool.setScheduledRetry("nope", retry)).not.toThrow();
		});

		it("counts the user's session edits as `touched` and tells the resume rules", () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			sidecars[0]?.emitStatus("ready");
			const changes = vi.fn();
			pool.onRunningChange = changes;
			const factA = () => pool.resumeFacts().find(fact => fact.tabId === "tab-a");

			expect(factA()).not.toHaveProperty("touched");
			pool.noteTouched("tab-a");
			expect(factA()?.touched).toBe(1);
			expect(changes).toHaveBeenCalled();
			pool.noteTouched("tab-a");
			expect(factA()?.touched).toBe(2);
		});

		it("counts the person's prompts as `prompted` and tells the resume rules", () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			sidecars[0]?.emitStatus("ready");
			const changes = vi.fn();
			pool.onRunningChange = changes;
			const factA = () => pool.resumeFacts().find(fact => fact.tabId === "tab-a");

			expect(factA()).not.toHaveProperty("prompted");
			pool.notePrompted("tab-a");
			expect(factA()?.prompted).toBe(1);
			expect(changes).toHaveBeenCalled();
			pool.notePrompted("tab-a");
			expect(factA()?.prompted).toBe(2);
			expect(() => pool.notePrompted("nope")).not.toThrow();
		});

		// A move counts as `touched` only once its command answered: the resume rules wait for the ones on their way.
		it("marks a tab's moves in flight until they answered, so the resume rules judge `touched` after", async () => {
			const { pool } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			const order: string[] = [];
			await pool.movesSettled("tab-a");

			const first = pool.beginMove("tab-a");
			const second = pool.beginMove("tab-a");
			const settled = pool.movesSettled("tab-a").then(() => order.push("settled"));
			first();
			await Promise.resolve();
			expect(order).toEqual([]);
			pool.noteTouched("tab-a");
			order.push("counted");
			second();
			await settled;
			expect(order).toEqual(["counted", "settled"]);
		});

		it("reports stock's pending auto-retry with its failure, and tells the resume rules when one starts", () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			const a = sidecars[0];
			a?.emitStatus("ready");
			a?.emitEvents([{ type: "agent_start" }]);
			const changes = vi.fn();
			pool.onRunningChange = changes;
			const factA = () => pool.resumeFacts().find(fact => fact.tabId === "tab-a");

			a?.emitEvents([
				{ type: "auto_retry_start", attempt: 1, maxAttempts: 10, delayMs: 500, errorMessage: "Connection error." },
			]);
			expect(changes).toHaveBeenCalled();
			expect(factA()?.retry).toEqual({ errorMessage: "Connection error." });
			a?.emitEvents([{ type: "auto_retry_end", success: true, attempt: 1 }]);
			expect(factA()?.retry).toBeUndefined();
		});

		it("forgets an open ask when its omp exits or restarts: no 'asking' outlives the process", async () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			const a = sidecars[0];
			a?.emitStatus("ready");
			a?.emitEvents([{ type: "agent_start" }]);
			a?.emitUiRequest({ id: "ask-1", method: "ask", title: "Which?", questions: [] });
			const factA = () => pool.resumeFacts().find(fact => fact.tabId === "tab-a");
			expect(factA()?.awaitingUi).toBe(true);
			const changes = vi.fn();
			pool.onRunningChange = changes;

			// omp crashed: the restarted process never heard of that request.
			a?.emitStatus("restarting");
			expect(factA()).toMatchObject({ running: false, awaitingUi: false });
			expect(changes).toHaveBeenCalled();
			a?.emitStatus("ready");
			expect(factA()?.awaitingUi).toBe(false);
			// A late answer has no live request to reach.
			expect(await pool.routeSideChannel("ask-1", { type: "extension_ui_response", id: "ask-1" })).toBe(false);
		});

		it("keeps a paired host's open ask through a link blip, and drops it once the host reports its omp gone", async () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			const a = sidecars[0];
			a?.emitStatus("ready");
			a?.emitUiRequest({ id: "ask-1", method: "ask", title: "Which?", questions: [] });

			// The link dropped and came back: the host's omp still holds the ask.
			a?.emitLinkStatus("error");
			a?.emitLinkStatus("starting");
			expect(pool.openRequests(fw.win).map(open => open.request.id)).toEqual(["ask-1"]);
			a?.emitStatus("ready");
			expect(pool.openRequests(fw.win).map(open => open.request.id)).toEqual(["ask-1"]);

			// The host itself says its omp restarted: that request is gone with it.
			a?.emitStatus("restarting");
			expect(pool.openRequests(fw.win)).toEqual([]);
			expect(await pool.routeSideChannel("ask-1", { type: "extension_ui_response", id: "ask-1" })).toBe(false);
		});

		it("replaces a paired host's open asks with the list its re-attach sends, closing the gone ones' cards", async () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			const a = sidecars[0];
			if (!a) throw new Error("expected a sidecar");
			a.emitStatus("ready");
			a.emitUiRequest({ id: "stale", method: "confirm", title: "Deploy?", message: "" });
			a.emitUiRequest({ id: "kept", method: "ask", questions: [] });
			const kept = pool.openRequests(fw.win)[1]?.request;
			const raised = { type: "extension_ui_request", id: "raised", method: "input", title: "Name?" };
			const uiSent = () => fw.sentTo(IPC_EVENTS.EXTENSION_UI).map(entry => entry.data);

			// The link dropped and came back; the host's omp withdrew one ask meanwhile and raised another.
			a.emitLinkStatus("error");
			a.emitLinkStatus("starting");
			a.emitStatus("ready");
			fw.sent.length = 0;
			a.emit("openAsks", [kept, raised]);
			expect(pool.openRequests(fw.win).map(open => open.request.id)).toEqual(["kept", "raised"]);
			expect(pool.resumeFacts()[0]?.awaitingUi).toBe(true);
			// The gone one's card closes; the reconnect's `starting` cleared the page, so the open ones come back.
			// One this window already showed is marked `resent` (its OS notification went out then); the new one is not.
			expect(uiSent()).toEqual([
				{
					tabId: "tab-a",
					request: { type: "extension_ui_request", id: "withdrawn:stale", method: "cancel", targetId: "stale" },
				},
				{ tabId: "tab-a", request: kept, resent: true },
				{ tabId: "tab-a", request: raised },
			]);
			expect(await pool.routeSideChannel("stale", { type: "extension_ui_response", id: "stale" })).toBe(false);

			// An answer on its way when the list was taken: neither dropped nor shown again.
			const delivered = Promise.withResolvers<void>();
			vi.spyOn(a, "sendSideChannel").mockReturnValueOnce(delivered.promise);
			const answering = pool.routeSideChannel("kept", { type: "extension_ui_response", id: "kept", answers: [] });
			fw.sent.length = 0;
			a.emit("openAsks", [kept, raised]);
			expect(uiSent()).toEqual([{ tabId: "tab-a", request: raised, resent: true }]);
			delivered.resolve();
			expect(await answering).toBe(true);
			expect(pool.openRequests(fw.win).map(open => open.request.id)).toEqual(["raised"]);

			// The host's omp restarted while the link was down and holds nothing now.
			fw.sent.length = 0;
			a.emit("openAsks", []);
			expect(pool.openRequests(fw.win)).toEqual([]);
			expect(pool.resumeFacts()[0]?.awaitingUi).toBe(false);
			expect(uiSent()).toEqual([
				{
					tabId: "tab-a",
					request: { type: "extension_ui_request", id: "withdrawn:raised", method: "cancel", targetId: "raised" },
				},
			]);
		});

		it("starts a deferred tab's process on demand and finds the tab of a session", () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl", "agent", undefined, false, false, true);
			expect(sidecars[0]?.status).toBe("asleep");
			expect(pool.tabForSession("/sessions/a.jsonl")).toBe("tab-a");
			expect(pool.tabForSession("/sessions/none.jsonl")).toBeNull();

			expect(pool.startTab("tab-a")).toBe(sidecars[0]);
			expect(sidecars[0]?.status).not.toBe("asleep");
			expect(pool.startTab("missing")).toBeNull();
		});

		it("shows the wait a paired host holds for its tab (the host's `awaitingConnection` event)", () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			const a = sidecars[0];
			a?.emitStatus("ready");
			a?.emit("awaitingConnection", true);
			expect(pool.resumeFacts()[0]?.awaitingConnection).toBe(true);
			expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({
				tabId: "tab-a",
				awaitingConnection: true,
			});
			// The link dropping does not end the host's wait.
			a?.emitStatus("error");
			expect(pool.resumeFacts()[0]?.awaitingConnection).toBe(true);
			a?.emit("awaitingConnection", false);
			expect(pool.resumeFacts()[0]?.awaitingConnection).toBe(false);
		});

		it("shows the retry a paired host scheduled for its tab (the host's `scheduledRetry` event)", () => {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			const a = sidecars[0];
			a?.emitStatus("ready");
			const retry = { at: 40_000, attempt: 2 };
			a?.emit("scheduledRetry", retry);
			expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({ tabId: "tab-a", scheduledRetry: retry });
			expect(pool.tabsForWindow(fw.win)[0]?.scheduledRetry).toEqual(retry);
			a?.emit("scheduledRetry", undefined);
			expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).not.toHaveProperty("scheduledRetry");
		});
	});

	// 7 Nov 2026, a paired host: a tab's turn ended with four background subagents still working, its omp died of an
	// uncaught exception two minutes later, Momo started it again, and the session sat idle: nothing revived the
	// subagents or told the agent they had stopped. Its omp ending under the work is a relaunch for that tab.
	describe("an omp that ends under its work continues on the next one (turn-resume.ts)", () => {
		const CONTINUING: Record<string, true> = { restore_interrupted: true, retry: true, prompt: true };
		/** Let the resume's async chain (ready → command → sync) finish. */
		const settle = async () => {
			for (let i = 0; i < 40; i++) await Promise.resolve();
		};

		function world(options: { enabled?: boolean } = {}) {
			const { pool, sidecars } = fakePool();
			const fw = fakeWindow(1);
			pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
			const a = sidecars[0] as FakeSidecar;
			a.emitStatus("ready");
			const dir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-exit-"));
			const store = new InterruptedTurnStore(path.join(dir, "interrupted-turns.json"));
			const resume = new TurnResume({
				store,
				pool,
				network: { online: true, shouldWait: () => false, verify: async () => true },
				enabled: () => options.enabled ?? true,
				frozen: () => false,
				scheduledRetry: { delays: [30_000], schedule: () => () => {} },
				now: () => 1_000,
				openTab: () => null,
			});
			pool.onRunningChange = () => resume.sync();
			resume.launch();
			const finished = { role: "assistant", content: [], stopReason: "stop" };
			return {
				pool,
				a,
				store,
				continued: () => a.rpcCommands.filter(command => CONTINUING[command.type]).map(command => command.type),
				/** A turn that answered and ended; `background` work (a subagent, a job) keeps the session unsettled. */
				turnEnds: (background: boolean) => {
					a.emitEvents([{ type: "agent_start" }]);
					a.emitEvents([{ type: "agent_end", messages: [finished] }]);
					a.emit("promptResult", { type: "prompt_result", sessionSettled: !background });
				},
				/** The omp died (an uncaught exception) and its manager starts the next one on the same session. */
				ompDies: async () => {
					a.emitStatus("restarting");
					a.emitStatus("starting");
					a.emitStatus("ready");
					await settle();
				},
			};
		}

		it("revives the background subagents of an idle session and tells its agent, without retrying the ended turn", async () => {
			const w = world();
			w.a.answers.restore_interrupted = { turn: false, subagents: ["0-CalStoreFix"], jobs: [], followUp: true };
			w.turnEnds(true);
			await w.ompDies();
			expect(w.continued()).toEqual(["restore_interrupted"]);
		});

		it("tells the agent of an idle session which background job the dead omp took down", async () => {
			const w = world();
			w.a.answers.restore_interrupted = { turn: false, subagents: [], jobs: ["bash-3"], followUp: true };
			w.turnEnds(true);
			await w.ompDies();
			expect(w.continued()).toEqual(["restore_interrupted"]);
		});

		it("never retries a turn that had ended, when the restore finds nothing to go on with", async () => {
			const w = world();
			w.a.answers.restore_interrupted = { turn: false, subagents: [], jobs: [], followUp: false };
			w.turnEnds(true);
			await w.ompDies();
			expect(w.continued()).toEqual(["restore_interrupted"]);
			expect(w.store.read()).toEqual([]);
		});

		it("continues a turn the omp died in", async () => {
			const w = world();
			w.a.answers.restore_interrupted = { turn: true, subagents: [] };
			w.a.emitEvents([{ type: "agent_start" }]);
			await w.ompDies();
			expect(w.continued()).toEqual(["restore_interrupted"]);
		});

		it("leaves alone a session with no work left, a stopped one, and any when the setting is off", async () => {
			const idle = world();
			idle.turnEnds(false);
			await idle.ompDies();
			expect(idle.continued()).toEqual([]);

			const stopped = world();
			stopped.a.emitEvents([{ type: "agent_start" }]);
			stopped.pool.noteStopped("tab-a");
			await stopped.ompDies();
			expect(stopped.continued()).toEqual([]);

			const off = world({ enabled: false });
			off.turnEnds(true);
			await off.ompDies();
			expect(off.continued()).toEqual([]);
		});
	});

	it("tracks the session a get_state reports in one push, so a later session_info_update is no change", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/one.jsonl");
		const a = sidecars[0];
		a?.emitSessionInfo({ sessionId: "one" });
		const pushes = fw.sentTo(IPC_EVENTS.TAB_STATUS).length;

		// An in-tab switch_session: the hydrate's get_state reports the new session.
		a?.emitSessionIdentity({ sessionId: "two", sessionFile: "/sessions/two.jsonl" });
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS)).toHaveLength(pushes + 1);
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({
			tabId: "tab-a",
			sessionId: "two",
			sessionPath: "/sessions/two.jsonl",
		});
		expect(pool.sessionOwner("/sessions/one.jsonl")).toBeNull();

		// omp's own session_info_update for that session arrives much later: the
		// file stays owned, and the id it carries is the one already reported.
		a?.emitSessionInfo({ sessionId: "two", title: "Second" });
		expect(pool.sessionOwner("/sessions/two.jsonl")).toEqual({ tabId: "tab-a", winId: 1 });
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({ sessionId: "two", title: "Second" });
	});

	it("drops the old session's title when another session takes the tab, and keeps a same-session one", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/one.jsonl");
		const a = sidecars[0];
		a?.emitSessionInfo({ sessionId: "one", title: "Refactor auth flow" });
		// The same session re-reported (heartbeat get_state) keeps its title.
		a?.emitSessionIdentity({ sessionId: "one", sessionFile: "/sessions/one.jsonl" });
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({ title: "Refactor auth flow" });

		// A new session (or a project switch) is unnamed: stock sends no
		// session_info_update for it, so the old name must not stick to the tab.
		a?.emitSessionIdentity({ sessionId: "two" });
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).not.toHaveProperty("title");
		// A switch to a named session shows that name at once.
		a?.emitSessionIdentity({ sessionId: "three", sessionFile: "/sessions/three.jsonl", sessionName: "Docs search" });
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({ sessionId: "three", title: "Docs search" });
	});

	it("shows the live omp's name over the title the layout seeded and over one renamed on disk while it slept", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire(
			"/a",
			fw.win,
			"tab-a",
			"/sessions/one.jsonl",
			"agent",
			undefined,
			false,
			false,
			false,
			"Old layout name",
		);
		const a = sidecars[0];
		expect(pool.tabsForWindow(fw.win)[0]?.title).toBe("Old layout name");
		// The omp's first report names the session: renamed since the layout saved it.
		a?.emitSessionIdentity({ sessionId: "one", sessionFile: "/sessions/one.jsonl", sessionName: "Renamed" });
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({ title: "Renamed" });
		// An omp started again on the same session, renamed on disk meanwhile, says its name again.
		a?.emitSessionIdentity({ sessionId: "one", sessionFile: "/sessions/one.jsonl", sessionName: "Renamed asleep" });
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({ title: "Renamed asleep" });
		// The same session reported without a name keeps it.
		a?.emitSessionIdentity({ sessionId: "one", sessionFile: "/sessions/one.jsonl" });
		expect(pool.tabsForWindow(fw.win)[0]?.title).toBe("Renamed asleep");
	});

	it("tells the windows the automatic title beside a typed name, its clearing, and drops it for another session", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/one.jsonl");
		const a = sidecars[0];
		a?.emitSessionIdentity({ sessionId: "one", sessionFile: "/sessions/one.jsonl", sessionName: "Typed" });
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).not.toHaveProperty("autoTitle");
		a?.emitSessionInfo({ autoTitle: "Fix login bug", sessionId: "one" });
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({
			title: "Typed",
			autoTitle: "Fix login bug",
		});
		// The title became automatic again: the windows drop the one they show.
		a?.emitSessionInfo({ autoTitle: null, sessionId: "one" });
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({ autoTitle: null });
		a?.emitSessionInfo({ autoTitle: "Fix login bug", sessionId: "one" });
		// Another session takes the tab: the old one's automatic title is not its own.
		a?.emitSessionIdentity({ sessionId: "two", sessionFile: "/sessions/two.jsonl" });
		expect(pool.tabsForWindow(fw.win)[0]).not.toHaveProperty("autoTitle");
	});

	it("drops the old session's automatic title when a session_info_update names another session first", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/sessions/a.jsonl");
		const a = sidecars[0];
		a?.emitSessionInfo({ sessionId: "A", title: "A", autoTitle: "Fix login bug" });
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({ autoTitle: "Fix login bug" });
		a?.emitSessionInfo({ sessionId: "B", title: "B" });
		expect(fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).not.toHaveProperty("autoTitle");
		a?.emitSessionIdentity({ sessionId: "B", sessionFile: "/sessions/b.jsonl", sessionName: "B" });
		expect(pool.tabsForWindow(fw.win)[0]).not.toHaveProperty("autoTitle");
	});

	it("holds one window-closed listener however many tabs the window has, and a released tab is not released again", () => {
		// A listener per tab passed Node's limit of 10 once a window held 11 tabs (MaxListenersExceededWarning).
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		const before = fw.win.listenerCount("closed");
		const ids = Array.from({ length: 12 }, (_, index) => `tab-${index}`);
		for (const id of ids) pool.acquire(`/${id}`, fw.win, id);
		expect(fw.win.listenerCount("closed")).toBe(before + 1);

		expect(pool.releaseTab("tab-3")).toBe(true);
		const disposed = sidecars.filter(sidecar => sidecar.disposed).length;
		fw.close();
		expect(sidecars.filter(sidecar => sidecar.disposed)).toHaveLength(disposed + 11);
		for (const id of ids) expect(pool.releaseTab(id)).toBe(false);
	});
});

describe("SidecarPool worktree.onStart hooks", () => {
	it("hands a new tab's facts to the start-gate hook and installs the gate before the sidecar starts", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(7);
		const seen: Array<{ tabId: string; winId: number; facts: unknown }> = [];
		const gate: SidecarStartGate = async () => null;
		pool.worktreeStartGate = (tabId, winId, facts) => {
			seen.push({ tabId, winId, facts });
			return facts.fresh ? gate : null;
		};

		pool.acquire("/repo", fw.win, "tab-new", undefined, "agent", undefined, true);
		pool.acquire("/repo", fw.win, "tab-resume", "/s/one.jsonl", "agent", undefined, false);

		expect(seen).toEqual([
			{
				tabId: "tab-new",
				winId: 7,
				facts: {
					kind: "agent",
					sessionPath: undefined,
					device: undefined,
					worktree: undefined,
					fresh: true,
					placeholder: false,
					deferStart: false,
				},
			},
			expect.objectContaining({
				tabId: "tab-resume",
				facts: expect.objectContaining({ sessionPath: "/s/one.jsonl" }),
			}),
		]);
		expect(sidecars[0]?.gates).toEqual([{ gate, afterStart: false }]);
		expect(sidecars[0]?.started).toBe(true);
		expect(sidecars[1]?.gates).toEqual([]);
	});

	it("binds a lifecycle worktree, shows it on TAB_STATUS, and never persists the ownership", () => {
		const { pool } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/repo", fw.win, "tab-a", undefined, "agent", undefined, true);
		const binding = {
			name: "wt/20261009-120000",
			branch: "wt/20261009-120000",
			baseCwd: "/repo",
			path: "/wt/wt-20261009-120000-1234567",
			lifecycle: true as const,
		};
		fw.sent.length = 0;

		expect(pool.bindWorktree("tab-a", binding)).toBe(true);
		expect(pool.bindWorktree("gone", binding)).toBe(false);
		const pushed = fw.sentTo(IPC_EVENTS.TAB_STATUS).map(entry => entry.data as IpcTabStatusPayload);
		expect(pushed.at(-1)?.worktree).toEqual(binding);
		expect(pool.tabLayoutForWindow(fw.win)?.tabs[0]?.worktree).toEqual({
			name: binding.name,
			branch: binding.branch,
			baseCwd: binding.baseCwd,
			path: binding.path,
		});
	});

	it("reports every release with the tab's process exit, closed tab or closed window alike", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		const released: string[] = [];
		pool.onTabReleased = (tabId, exited) => {
			released.push(tabId);
			void exited.then(() => released.push(`${tabId}:exited`));
		};
		pool.acquire("/a", fw.win, "tab-a");
		pool.acquire("/b", fw.win, "tab-b");
		pool.acquire("/c", fw.win, "tab-c");

		expect(pool.releaseTab("tab-a")).toBe(true);
		const waited = pool.releaseTabWhenExited("tab-b");
		expect(released).toEqual(["tab-a", "tab-b"]);
		sidecars[1]?.exited.resolve();
		await waited;
		fw.close();
		expect(released).toContain("tab-c");
		expect(released).toContain("tab-b:exited");
	});

	it("holds a released tab's omp as going until its process exited, and none for a tab nothing released", async () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		expect(pool.releaseTab("tab-a")).toBe(true);
		let exited = false;
		const waiting = pool.whenTabExited("tab-a").then(() => {
			exited = true;
		});
		await Promise.resolve();
		expect(exited).toBe(false);
		sidecars[0]?.exited.resolve();
		await waiting;
		expect(exited).toBe(true);
		await pool.whenTabExited("tab-never-opened");
	});
});

describe("SidecarPool multi-viewer", () => {
	/** A desktop window owning tab-a, and a web device's window (negative id) viewing it. */
	function shared() {
		const { pool, sidecars } = fakePool();
		const desktop = fakeWindow(1);
		const phone = fakeWindow(-1);
		pool.acquire("/a", desktop.win, "tab-a");
		const [sidecar] = sidecars;
		if (!sidecar) throw new Error("no sidecar");
		sidecar.emitStatus("ready");
		expect(pool.attachViewer(phone.win, "tab-a")).toBe(true);
		desktop.sent.length = 0;
		phone.sent.length = 0;
		return { pool, sidecar, desktop, phone };
	}

	it("fans one set of sidecar listeners out to every window that shows the tab", () => {
		const { pool, sidecar, desktop, phone } = shared();
		// One full wiring for both windows.
		expect(sidecar.listenerCount("beforeResponse")).toBe(1);
		sidecar.emitAgentEvents(["agent_start"]);
		expect(desktop.sentTo(IPC_EVENTS.EVENTS_BATCH)).toHaveLength(1);
		expect(phone.sentTo(IPC_EVENTS.EVENTS_BATCH)).toHaveLength(1);
		expect(phone.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({ tabId: "tab-a", status: "running" });
		expect(desktop.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({ tabId: "tab-a", status: "running" });

		// Each window has its own view: hiding the tab in the desktop keeps the phone's stream.
		pool.acquire("/b", desktop.win, "tab-b");
		expect(pool.setActiveTab(desktop.win, "tab-b")).toBe(true);
		desktop.sent.length = 0;
		phone.sent.length = 0;
		sidecar.emitAgentEvents(["agent_end"]);
		expect(desktop.sentTo(IPC_EVENTS.EVENTS_BATCH)).toHaveLength(0);
		expect(phone.sentTo(IPC_EVENTS.EVENTS_BATCH)).toHaveLength(1);
		expect(pool.activeTabForWindow(phone.win)).toBe("tab-a");
	});

	it("hands every window at the same message one push, and a window that joined mid-message its own whole one", () => {
		const { pool, sidecar, desktop, phone } = shared();
		const update = (delta: string) => ({
			type: "message_update",
			message: { role: "assistant", timestamp: 5, content: [{ type: "text", text: `so far ${delta}` }] },
			assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta },
		});
		sidecar.emitEvents([update("a")]);
		// A second phone opens the tab mid-message: it never saw the message's start.
		const late = fakeWindow(-2);
		expect(pool.attachViewer(late.win, "tab-a")).toBe(true);
		sidecar.emitEvents([update("b")]);
		const lastPush = (win: FakeWindow) => win.sentTo(IPC_EVENTS.EVENTS_BATCH).at(-1)?.data;
		// One slimmed batch and one push object for both: a web page's frame text is made once from it.
		expect(lastPush(phone)).toBe(lastPush(desktop));
		expect(lastPush(desktop)).toEqual({
			tabId: "tab-a",
			payload: [
				{
					type: "message_update",
					message: { role: "assistant", timestamp: 5 },
					assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "b" },
				},
			],
		});
		expect(lastPush(late)).toEqual({ tabId: "tab-a", payload: [update("b")] });
	});

	it("lists a viewed tab as shared, counts its viewers, and lets the viewer reach it", () => {
		const { pool, sidecar, desktop, phone } = shared();
		expect(pool.tabsForWindow(phone.win)).toMatchObject([{ tabId: "tab-a", shared: true, viewerCount: 1 }]);
		expect(pool.tabsForWindow(desktop.win)[0]).toMatchObject({ tabId: "tab-a", viewerCount: 1 });
		expect(pool.tabsForWindow(desktop.win)[0]?.shared).toBeUndefined();
		expect(pool.sidecarForTab(phone.win, "tab-a")).toBe(sidecar);
		expect(pool.tabTarget(phone.win, "tab-a")).toMatchObject({ tabId: "tab-a", winId: 1 });
		expect(pool.isShared("tab-a")).toBe(true);
		// The saved layout stays the owner's.
		expect(pool.tabLayoutForWindow(phone.win)).toBeNull();
	});

	it("tells the tab's omp it is shown while any window shows it, a phone's page alone included", () => {
		const { pool, sidecar, desktop, phone } = shared();
		expect(sidecar.shownCalls).toEqual([["windows", true]]);
		// The desktop moves on; the phone still shows the tab.
		pool.acquire("/b", desktop.win, "tab-b");
		expect(pool.setActiveTab(desktop.win, "tab-b")).toBe(true);
		expect(sidecar.shownCalls).toEqual([["windows", true]]);
		// The phone leaves too: nobody shows it.
		expect(pool.detachViewer(phone.win, "tab-a")).toBe(true);
		expect(sidecar.shownCalls.at(-1)).toEqual(["windows", false]);
		expect(pool.setActiveTab(desktop.win, "tab-a")).toBe(true);
		expect(sidecar.shownCalls.at(-1)).toEqual(["windows", true]);
	});

	it("takes the first answer to an ask; the other window's card closes and its late answer is refused", async () => {
		const { pool, sidecar, desktop, phone } = shared();
		sidecar.emitExtensionUi("req-1");
		expect(desktop.sentTo(IPC_EVENTS.EXTENSION_UI)).toHaveLength(1);
		expect(phone.sentTo(IPC_EVENTS.EXTENSION_UI)).toHaveLength(1);
		expect(pool.openRequests(phone.win).map(open => open.request.id)).toEqual(["req-1"]);

		const yes = { type: "extension_ui_response", id: "req-1", confirmed: true };
		expect(await pool.routeSideChannel("req-1", yes, undefined, phone.win)).toBe(true);
		expect(sidecar.sentFrames).toEqual([yes]);
		expect(desktop.sentTo(IPC_EVENTS.EXTENSION_UI).at(-1)?.data).toEqual({
			tabId: "tab-a",
			request: { type: "extension_ui_request", id: "answered:req-1", method: "cancel", targetId: "req-1" },
			answeredElsewhere: true,
		});
		expect(phone.sentTo(IPC_EVENTS.EXTENSION_UI)).toHaveLength(1);

		const no = { type: "extension_ui_response", id: "req-1", confirmed: false };
		await expect(pool.routeSideChannel("req-1", no, undefined, desktop.win)).rejects.toThrow("[already_answered]");
		await expect(pool.routeSideChannel("req-1", no, "tab-a", desktop.win)).rejects.toThrow("[already_answered]");
		expect(sidecar.sentFrames).toEqual([yes]);
	});

	it("lets every window answer again when the first answer never reached the omp", async () => {
		const { pool, sidecar, desktop, phone } = shared();
		sidecar.emitExtensionUi("req-1");
		const response = { type: "extension_ui_response", id: "req-1", confirmed: true };
		sidecar.sideChannelError = new Error("link down");
		await expect(pool.routeSideChannel("req-1", response, undefined, phone.win)).rejects.toThrow("link down");
		sidecar.sideChannelError = undefined;
		expect(await pool.routeSideChannel("req-1", response, undefined, desktop.win)).toBe(true);
		expect(phone.sentTo(IPC_EVENTS.EXTENSION_UI).at(-1)?.data).toMatchObject({ answeredElsewhere: true });
	});

	it("lets a viewer leave without touching the sidecar or the owner's view", () => {
		const { pool, sidecar, desktop, phone } = shared();
		expect(pool.detachViewer(desktop.win, "tab-a")).toBe(false);
		phone.close();
		expect(sidecar.disposed).toBe(false);
		expect(pool.isShared("tab-a")).toBe(false);
		expect(pool.size).toBe(1);
	});

	it("lets a viewer close the tab in its own window and keep its other view", () => {
		const { pool, sidecar, desktop, phone } = shared();
		expect(pool.detachViewer(phone.win, "tab-a")).toBe(true);
		expect(sidecar.disposed).toBe(false);
		expect(pool.tabsForWindow(phone.win)).toEqual([]);
		expect(pool.activeTabForWindow(phone.win)).toBeNull();
		expect(phone.sentTo(IPC_EVENTS.TAB_LIST_CHANGED).at(-1)?.data).toEqual({ tabs: [] });
		expect(pool.tabsForWindow(desktop.win)[0]?.viewerCount).toBeUndefined();
		expect(desktop.sentTo(IPC_EVENTS.TAB_LIST_CHANGED).at(-1)?.data).toEqual({
			tabs: pool.tabsForWindow(desktop.win),
		});
		expect(sidecar.listenerCount("beforeResponse")).toBe(1);
		desktop.sent.length = 0;
		sidecar.emitAgentEvents(["agent_start"]);
		expect(desktop.sentTo(IPC_EVENTS.EVENTS_BATCH)).toHaveLength(1);
	});

	it("releases the tab for every window when its owner window closes", () => {
		const { pool, sidecar, desktop, phone } = shared();
		desktop.close();
		expect(sidecar.disposed).toBe(true);
		expect(pool.size).toBe(0);
		expect(phone.sentTo(IPC_EVENTS.TAB_LIST_CHANGED).at(-1)?.data).toEqual({ tabs: [] });
		expect(pool.activeTabForWindow(phone.win)).toBeNull();
	});

	it("tells the omp a draft is empty only once every window's is, and again when a busy viewer leaves", async () => {
		const { pool, sidecar, desktop, phone } = shared();
		const command = "set_idle_compaction_draft";
		expect(pool.noteDraft("tab-a", desktop.win.webContents.id, command, true)).toBe(true);
		expect(pool.noteDraft("tab-a", phone.win.webContents.id, command, false)).toBe(false);
		expect(pool.noteDraft("tab-a", desktop.win.webContents.id, command, true)).toBe(false);
		// The other draft command is counted on its own.
		expect(pool.noteDraft("tab-a", desktop.win.webContents.id, "set_next_prompt_draft", true)).toBe(true);
		phone.close();
		await Promise.resolve();
		expect(sidecar.rpcCommands).toEqual([{ type: command, empty: true }]);
		expect(pool.noteDraft("tab-a", desktop.win.webContents.id, command, true)).toBe(true);
	});
});

describe("SidecarPool tab activity (the observer Web Push listens to)", () => {
	function observed() {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		const a = sidecars[0];
		if (!a) throw new Error("expected a sidecar");
		a.emitStatus("ready");
		a.emitSessionInfo({ title: "Refactor" });
		const seen: TabActivity[] = [];
		pool.observeTabs(activity => seen.push(activity));
		return { pool, a, fw, seen };
	}
	const reply = (stopReason: string, extra: Record<string, unknown> = {}) => ({
		type: "agent_end",
		messages: [{ role: "assistant", content: [{ type: "text", text: "All done." }], stopReason, ...extra }],
	});

	it("announces a turn starting and settling idle, with how it ended", () => {
		const { a, seen } = observed();
		a.emitEvents([{ type: "agent_start" }]);
		a.emitEvents([reply("stop")]);
		expect(seen).toEqual([
			{ type: "busy", tabId: "tab-a" },
			{ type: "idle", tabId: "tab-a", outcome: { stopReason: "stop", reply: "All done." } },
		]);
	});

	it("announces a fast turn that starts and ends inside one batch as idle", () => {
		const { a, seen } = observed();
		a.emitEvents([{ type: "agent_start" }, reply("error", { errorMessage: "boom", content: [] })]);
		expect(seen).toEqual([{ type: "idle", tabId: "tab-a", outcome: { stopReason: "error", errorMessage: "boom" } }]);
	});

	it("announces a running turn's step once per batch that starts or ends a tool call or writes a reply", () => {
		const { a, seen } = observed();
		a.emitEvents([{ type: "agent_start" }]);
		a.emitEvents([
			{ type: "tool_execution_start", toolCallId: "c1", toolName: "bash", args: {} },
			{ type: "tool_execution_update", toolCallId: "c1", toolName: "bash", args: {}, partialResult: {} },
		]);
		// A streamed delta alone is no step.
		a.emitEvents([{ type: "message_update", message: { role: "assistant", content: [] } }]);
		a.emitEvents([{ type: "message_end", message: { role: "assistant", content: [] } }]);
		expect(seen).toEqual([
			{ type: "busy", tabId: "tab-a" },
			{ type: "step", tabId: "tab-a" },
			{ type: "step", tabId: "tab-a" },
		]);
	});

	it("waits for background work: idle comes at session_settled, not at agent_end", () => {
		const { a, seen } = observed();
		a.emitEvents([{ type: "agent_start" }]);
		a.emit("promptResult", { type: "prompt_result", sessionSettled: false });
		a.emitEvents([reply("stop")]);
		expect(seen.map(activity => activity.type)).toEqual(["busy"]);
		a.emit("sessionSettled", { type: "session_settled" });
		expect(seen.map(activity => activity.type)).toEqual(["busy", "idle"]);
		expect(seen[1]).toMatchObject({ outcome: { stopReason: "stop" } });
	});

	it("does not announce the middle of an auto-retry saga as settled", () => {
		const { a, seen } = observed();
		a.emitEvents([{ type: "agent_start" }]);
		a.emitEvents([{ type: "auto_retry_start", attempt: 1, maxAttempts: 3, delayMs: 10, errorMessage: "529" }]);
		a.emitEvents([reply("error", { errorMessage: "529", content: [] })]);
		expect(seen.map(activity => activity.type)).toEqual(["busy"]);
		a.emitEvents([{ type: "auto_retry_end", success: false, attempt: 3, finalError: "overloaded" }]);
		expect(seen.at(-1)).toEqual({
			type: "idle",
			tabId: "tab-a",
			outcome: { stopReason: "error", errorMessage: "overloaded" },
		});
	});

	it("announces an ask when it is raised and when it is answered", async () => {
		const { pool, a, seen } = observed();
		a.emitUiRequest({ id: "ask-1", method: "confirm", title: "Deploy?", message: "" });
		expect(seen).toEqual([{ type: "ask", tabId: "tab-a", requestId: "ask-1", text: "Deploy?" }]);
		await pool.routeSideChannel("ask-1", { type: "extension_ui_response", id: "ask-1", confirmed: true });
		expect(seen.at(-1)).toEqual({
			type: "askClosed",
			tabId: "tab-a",
			requestId: "ask-1",
			answered: { title: "Deploy?", choice: "yes" },
		});
		expect(seen).toHaveLength(2);
	});

	it("journals only submitted work decisions, with an exact request, host actor and no body", async () => {
		const { a, pool, fw } = observed();
		a.processAlive = true;
		const journal = vi.fn<NonNullable<SidecarLike["bridgeRequest"]>>(async () => ({}));
		a.bridgeRequest = journal;
		const ask = (id: string, title = "Work question") =>
			a.emitUiRequest({ id, method: "select", title, options: ["private answer"] });
		const frame = (id: string) => ({
			id,
			type: "extension_ui_response",
			value: "private answer",
			actor: "bot:forged",
		});
		ask("r1");
		await pool.routeSideChannel("r1", frame("r1"), "tab-a", fw.win, undefined, true);
		ask("r2");
		await pool.routeSideChannel("r2", frame("r2"), "tab-a", fw.win);
		ask("r3");
		await pool.routeSideChannel("r3", { ...frame("r3"), cancelled: true }, "tab-a");
		ask("r4", "[Momo] Confirm action");
		expect(await pool.routeSideChannel("r4", frame("r4"), "tab-a", fw.win, undefined, true)).toBe(false);
		ask("r-bot");
		const verified = frame("r-bot");
		answeringBot.set(verified, "registered");
		await pool.routeSideChannel("r-bot", verified, "tab-a");
		ask("r5");
		a.sideChannelRejection = new Error("not submitted");
		await expect(pool.routeSideChannel("r5", frame("r5"), "tab-a", fw.win, undefined, true)).rejects.toThrow();
		expect(journal.mock.calls).toEqual([
			["agent_control.workAnswer", { target: "tab-a", requestId: "r1", actor: "person", at: expect.any(Number) }],
			["agent_control.workAnswer", { target: "tab-a", requestId: "r2", actor: "unknown", at: expect.any(Number) }],
			[
				"agent_control.workAnswer",
				{ target: "tab-a", requestId: "r-bot", actor: "bot:registered", at: expect.any(Number) },
			],
		]);
	});

	it("says which option an approval was answered with, and that a dismissed card chose nothing", async () => {
		const { pool, a, seen } = observed();
		a.emitUiRequest({
			id: "tool-1",
			method: "select",
			title: "Allow tool: bash",
			options: ["Approve", "Always bash", "Deny"],
		});
		await pool.routeSideChannel("tool-1", { type: "extension_ui_response", id: "tool-1", value: "Always bash" });
		expect(seen.at(-1)).toMatchObject({ answered: { title: "Allow tool: bash", choice: "Always bash" } });
		a.emitUiRequest({ id: "ask-2", method: "input", title: "Name?" });
		await pool.routeSideChannel("ask-2", { type: "extension_ui_response", id: "ask-2", cancelled: true });
		expect(seen.at(-1)).toMatchObject({ answered: { title: "Name?", choice: "dismissed" } });
	});

	it("announces an ask omp withdrew, and every ask a restart of its omp took with it", () => {
		const { a, seen } = observed();
		a.emitUiRequest({ id: "ask-1", method: "select", title: "Which?", options: [] });
		a.emitUiRequest({ id: "cancel-1", method: "cancel", targetId: "ask-1" });
		expect(seen.map(activity => activity.type)).toEqual(["ask", "askClosed"]);
		a.emitUiRequest({ id: "ask-2", method: "input", title: "Name?" });
		a.emitStatus("restarting");
		expect(seen.slice(2)).toEqual([
			{ type: "ask", tabId: "tab-a", requestId: "ask-2", text: "Name?" },
			{ type: "askClosed", tabId: "tab-a", requestId: "ask-2" },
		]);
	});

	it("keeps a paired host's ask through a link blip, announces the ones a re-attach raised or withdrew, not the ones it re-sent", () => {
		const { a, seen } = observed();
		a.emitUiRequest({ id: "stale", method: "confirm", title: "Deploy?", message: "" });
		a.emitUiRequest({ id: "kept", method: "input", title: "Name?" });
		a.emitLinkStatus("error");
		a.emitLinkStatus("starting");
		a.emitStatus("ready");
		expect(seen.map(activity => activity.type)).toEqual(["ask", "ask"]);
		const keptRequest = { type: "extension_ui_request", id: "kept", method: "input", title: "Name?" };
		const raised = { type: "extension_ui_request", id: "raised", method: "input", title: "Other?" };
		a.emit("openAsks", [keptRequest, raised]);
		expect(seen.slice(2)).toEqual([
			{ type: "askClosed", tabId: "tab-a", requestId: "stale" },
			{ type: "ask", tabId: "tab-a", requestId: "raised", text: "Other?" },
		]);
	});

	it("keeps a paired host's turn running through a link blip and takes the host's reading on re-attach", () => {
		const { pool, a, seen } = observed();
		a.emitEvents([{ type: "agent_start" }]);
		a.emitLinkStatus("error");
		a.emitLinkStatus("starting");
		// The host's omp runs the turn on: it stays busy and no idle is announced while the link is down.
		expect(pool.tabFacts("tab-a")?.busy).toBe(true);
		a.emit("hostRun", { running: true, turn: true, elapsedMs: 5_000 });
		a.emitStatus("ready");
		expect(pool.tabFacts("tab-a")?.busy).toBe(true);
		expect(seen).toEqual([{ type: "busy", tabId: "tab-a" }]);

		// The turn ended while the link was down: the host's reading ends it here.
		a.emitLinkStatus("error");
		a.emit("hostRun", { running: false, turn: false });
		a.emitStatus("ready");
		expect(pool.tabFacts("tab-a")?.busy).toBe(false);
		expect(seen.at(-1)).toMatchObject({ type: "idle", tabId: "tab-a" });
	});

	it("announces a turn a re-attach found running, started by the host's clock, and lists that start", () => {
		const { pool, a, fw, seen } = observed();
		const before = Date.now();
		a.emit("hostRun", { running: true, turn: true, elapsedMs: 60_000 });
		expect(seen.at(-1)).toEqual({ type: "busy", tabId: "tab-a" });
		const since = pool.tabFacts("tab-a")?.runningSince ?? 0;
		expect(since).toBeLessThanOrEqual(before - 60_000 + 50);
		expect(since).toBeGreaterThan(before - 61_000);
		// The tab list carries it, so the opener's board has its clock with the running status.
		const status = fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data as IpcTabStatusPayload | undefined;
		expect(status).toMatchObject({ status: "running", runningSince: since });
	});

	it("lists a turn's own start, a new one after background work included", () => {
		const { pool, a, fw } = observed();
		a.emitEvents([{ type: "agent_start" }]);
		const first = pool.tabFacts("tab-a")?.runningSince;
		expect(first).toEqual(expect.any(Number));
		a.emit("promptResult", { type: "prompt_result", sessionSettled: false });
		a.emitEvents([reply("stop")]);
		expect(pool.tabFacts("tab-a")?.runningSince).toBe(first);
		fw.sent.length = 0;
		a.emitEvents([{ type: "agent_start" }]);
		const status = fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data as IpcTabStatusPayload | undefined;
		expect(status?.runningSince).toBe(pool.tabFacts("tab-a")?.runningSince);
		a.emit("sessionSettled", { type: "session_settled" });
		expect(pool.tabFacts("tab-a")?.runningSince).toBeUndefined();
	});

	it("reads a turn as over after a link blip when an older host re-sends no run state", () => {
		const { pool, a } = observed();
		a.emitEvents([{ type: "agent_start" }]);
		a.emitLinkStatus("error");
		expect(pool.tabFacts("tab-a")?.busy).toBe(true);
		a.emitStatus("ready");
		expect(pool.tabFacts("tab-a")?.busy).toBe(false);
	});

	// The device's own RemoteSidecar in front of the pool: the order of its frames is what the pool reads.
	it("keeps a paired host's turn and ask through a re-attach that finds the host's omp restarted", async () => {
		const link = {
			deviceId: "host-b",
			state: "online" as "online" | "offline",
			request: async <T>(method: string): Promise<T> =>
				(method === "tab.open" ? { cwd: "/a", kind: "agent", attached: true } : null) as T,
		};
		const remote = new RemoteSidecar({
			link,
			rtab: "r1",
			cwd: "/a",
			kind: "agent",
			fresh: true,
			offlineMessage: () => "offline",
			unansweredMessage: () => "unanswered",
			deferClose: () => {},
		});
		const pool = new SidecarPool(() => remote as unknown as SidecarLike);
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a");
		const seen: TabActivity[] = [];
		pool.observeTabs(activity => seen.push(activity));
		const settle = async () => {
			for (let i = 0; i < 5; i++) await Promise.resolve();
		};
		const event = (name: string, arg: unknown) => remote.handleEvent({ rtab: "r1", name, arg } as never);
		const hostStatus = (omp: string) =>
			event("status", { status: "ready", statusPayload: {}, processAlive: true, cwd: "/a", kind: "agent", omp });
		remote.start();
		await settle();
		hostStatus("omp-1");
		event("events", [{ type: "agent_start" }]);
		const ask = { type: "extension_ui_request", id: "ask-1", method: "input", title: "Name?" };
		event("extensionUi", ask);
		expect(pool.tabFacts("tab-a")?.busy).toBe(true);

		link.state = "offline";
		remote.linkStateChanged("offline");
		link.state = "online";
		remote.linkStateChanged("online");
		await settle();
		// The host restarted its omp while the link was down, and the new one runs the turn on and asks again (a resumed
		// turn): it re-sends its reading, its status naming the new omp, then the asks still open.
		event("run", { running: true, turn: true, elapsedMs: 4_000 });
		hostStatus("omp-2");
		event("openAsks", [ask]);

		expect(pool.tabFacts("tab-a")?.busy).toBe(true);
		const status = fw.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data as IpcTabStatusPayload | undefined;
		expect(status?.status).toBe("running");
		expect(seen.filter(activity => activity.type === "idle" || activity.type === "askClosed")).toEqual([]);
	});

	it("never announces a provider sign-in's own requests as asks", () => {
		const { pool, a, seen } = observed();
		pool.noteSignIn("tab-a", true, { providerId: "anthropic" });
		a.emitUiRequest({ id: "url-1", method: "open_url", url: "https://example.com/login" });
		a.emitUiRequest({ id: "paste-1", method: "input", title: "Paste the code" });
		expect(seen).toEqual([]);
	});

	it("announces a released tab, and an observer that throws never breaks the pool or the others", () => {
		const { pool, a, seen } = observed();
		const later: TabActivity[] = [];
		pool.observeTabs(() => {
			throw new Error("observer failed");
		});
		const stop = pool.observeTabs(activity => later.push(activity));
		a.emitEvents([{ type: "agent_start" }]);
		expect(seen).toEqual([{ type: "busy", tabId: "tab-a" }]);
		expect(later).toEqual(seen);
		stop();
		pool.releaseTab("tab-a");
		expect(seen.at(-1)).toEqual({ type: "released", tabId: "tab-a" });
		expect(later).toHaveLength(1);
	});

	it("reports a live tab's facts for the debounce's second look, null once it is gone", () => {
		const { pool, a } = observed();
		expect(pool.tabFacts("tab-a")).toEqual({
			title: "Refactor",
			busy: false,
			awaitingConnection: false,
			retrying: false,
			scheduledRetry: false,
		});
		a.emitEvents([{ type: "agent_start" }]);
		pool.setAwaitingConnection("tab-a", true);
		a.emitEvents([{ type: "auto_retry_start", attempt: 1, maxAttempts: 3, delayMs: 10, errorMessage: "529" }]);
		expect(pool.tabFacts("tab-a")).toEqual({
			title: "Refactor",
			busy: true,
			runningSince: expect.any(Number),
			awaitingConnection: true,
			retrying: true,
			scheduledRetry: false,
		});
		pool.setScheduledRetry("tab-a", { at: 1_000, attempt: 1 });
		expect(pool.tabFacts("tab-a")?.scheduledRetry).toBe(true);
		pool.setScheduledRetry("tab-a", undefined);
		expect(pool.tabFacts("tab-a")?.scheduledRetry).toBe(false);
		pool.releaseTab("tab-a");
		expect(pool.tabFacts("tab-a")).toBeNull();
		expect(pool.tabFacts("nope")).toBeNull();
	});
});

describe("SidecarPool hosted views (a window here showing a paired device's tab on this computer)", () => {
	function hostedView() {
		const { pool } = fakePool();
		const desktop = fakeWindow(1);
		const view = Object.assign(new FakeSidecar("/work"), { kind: "agent" as const });
		view.currentStatus = "ready";
		expect(pool.acquireHostedView(desktop.win, "tab-h", view as unknown as SidecarLike, "/s/x.jsonl")).toBe(true);
		return { pool, desktop, view };
	}

	it("lists the view as a shared tab of its window and owns the session here, yet runs and restarts nothing", () => {
		const { pool, desktop, view } = hostedView();
		expect(pool.tabsForWindow(desktop.win)).toMatchObject([
			{ tabId: "tab-h", shared: true, status: "ready", sessionPath: "/s/x.jsonl", active: true },
		]);
		expect(pool.sessionOwner("/s/x.jsonl")).toEqual({ tabId: "tab-h", winId: 1 });
		expect(pool.isHostedView("tab-h")).toBe(true);
		expect(view.started).toBe(false);
		view.emitAgentEvents(["agent_start"]);
		expect(desktop.sentTo(IPC_EVENTS.TAB_STATUS).at(-1)?.data).toMatchObject({ tabId: "tab-h", status: "running" });
		// The device's tab is the resume coordinator's, the quit guard's and the updaters': a view is none of theirs,
		// and a relaunch never reopens it as this computer's own omp.
		expect(pool.resumeFacts()).toEqual([]);
		expect(pool.tabInventory()).toEqual([]);
		expect(pool.tabLayoutForWindow(desktop.win)).toBeNull();
		expect(pool.workspaceDirs()).toEqual([]);
		view.emitAgentEvents(["agent_end"]);
		pool.restartOnNewOmp();
		pool.applyExtensionUpdate({ reload: false, restart: true, reconnect: [] });
		expect(view.restartArgs).toEqual([]);
	});

	it("closes the view without an error status when the device's tab ends, and the window's list drops it", () => {
		const { pool, desktop, view } = hostedView();
		desktop.sent.length = 0;
		view.emit(VIEW_ENDED_EVENT);
		expect(view.disposed).toBe(true);
		expect(pool.sessionOwner("/s/x.jsonl")).toBeNull();
		expect(pool.isHostedView("tab-h")).toBe(false);
		expect(desktop.sentTo(IPC_EVENTS.TAB_LIST_CHANGED).at(-1)?.data).toEqual({ tabs: [] });
		expect(desktop.sentTo(IPC_EVENTS.TAB_STATUS)).toEqual([]);
	});

	it("marks the cancel of an ask the device answered first as answered elsewhere, never omp's own withdrawal", () => {
		const { desktop, view } = hostedView();
		view.emitExtensionUi("ask-1");
		view.emitUiRequest({ id: "answered:ask-1", method: "cancel", targetId: "ask-1" });
		expect(desktop.sentTo(IPC_EVENTS.EXTENSION_UI).at(-1)?.data).toMatchObject({
			request: { method: "cancel", targetId: "ask-1" },
			answeredElsewhere: true,
		});
		view.emitExtensionUi("ask-2");
		view.emitUiRequest({ id: "c", method: "cancel", targetId: "ask-2" });
		expect(desktop.sentTo(IPC_EVENTS.EXTENSION_UI).at(-1)?.data).not.toHaveProperty("answeredElsewhere");
	});
});

describe("SidecarPool device views (a paired device viewing a tab of a window here)", () => {
	const MAC = { deviceId: "mac", name: "Mac" };
	function viewed() {
		const { pool, sidecars } = fakePool();
		const desktop = fakeWindow(1);
		pool.acquire("/a", desktop.win, "tab-a", "/s/a.jsonl");
		const [sidecar] = sidecars;
		if (!sidecar) throw new Error("no sidecar");
		sidecar.emitStatus("ready");
		const view = pool.viewForDevice("/s/a.jsonl", MAC, "Host B");
		if (!view) throw new Error("no view");
		desktop.sent.length = 0;
		return { pool, sidecar, desktop, view };
	}

	it("keeps one hosted view when the receiving window loses its acquireHostedView reply", () => {
		const { sidecar, view } = viewed();
		Object.assign(sidecar, { kind: "agent" });
		const { pool } = fakePool();
		const { win } = fakeWindow(2);
		const loseReply = vi.fn().mockImplementationOnce(() => core().abandon("drop the acquireHostedView reply"));
		pool.onWindowTabsChanged = loseReply;

		expect(pool.acquireHostedView(win, "tab-h", view, "/s/a.jsonl")).toBe(true);
		expect(loseReply).toHaveBeenCalled();
		expect(pool.tabsForWindow(win).map(tab => tab.tabId)).toEqual(["tab-h"]);
		expect(pool.isHostedView("tab-h")).toBe(true);
		expect(pool.sessionOwner("/s/a.jsonl")).toEqual({ tabId: "tab-h", winId: 2 });
		expect(pool.releaseTab("tab-h")).toBe(true);
	});

	it("tells a device that joins mid-turn how the window's turn stands, and since when", () => {
		const { sidecar, view } = viewed();
		expect(view.runReading()).toEqual({ running: false, turn: false });
		sidecar.emitAgentEvents(["agent_start"]);
		const reading = view.runReading();
		expect(reading).toMatchObject({ running: true, turn: true });
		expect(reading.elapsedMs).toBeGreaterThanOrEqual(0);
		// Mid-saga: the device's view heard no auto_retry_start, and the failed attempt is no outcome yet.
		sidecar.emitEvents([
			{ type: "auto_retry_start", attempt: 1, maxAttempts: 3, delayMs: 10, errorMessage: "socket closed" },
			{ type: "agent_end", messages: [], isTerminal: false },
		]);
		expect(view.runReading().saga).toMatchObject({
			attempt: 1,
			maxAttempts: 3,
			delayMs: 10,
			errorMessage: "socket closed",
			ended: true,
		});
	});

	it("hands the device the tab's omp: its stream but never its host tool calls, the tab counts it as a viewer", async () => {
		const { pool, sidecar, desktop, view } = viewed();
		expect(pool.viewForDevice("/s/none.jsonl", MAC, "Host B")).toBeNull();
		const seen: string[] = [];
		for (const name of ["events", "hostToolCall", "hostUriRequest"]) view.on(name, () => seen.push(name));
		sidecar.emitAgentEvents(["agent_start"]);
		sidecar.emitHostToolCall("h1");
		sidecar.emitHostUriRequest("u1");
		expect(seen).toEqual(["events"]);
		expect(pool.tabsForWindow(desktop.win)[0]).toMatchObject({ tabId: "tab-a", viewerCount: 1 });
		await view.rpcClient?.command({ type: "prompt", message: "hi" });
		expect(sidecar.rpcCommands).toEqual([
			{ type: "prompt_origin_set", origin: MAC, text: "hi" },
			{ type: "prompt", message: "hi" },
		]);
		// The device leaving takes only its listeners.
		view.removeAllListeners();
		view.dispose();
		expect(sidecar.disposed).toBe(false);
		expect(pool.tabsForWindow(desktop.win)[0]).not.toHaveProperty("viewerCount");
	});

	it("takes the first answer to an ask from the device or a window, and refuses the other's", async () => {
		const { pool, sidecar, desktop, view } = viewed();
		sidecar.emitExtensionUi("req-1");
		const yes = { type: "extension_ui_response", id: "req-1", confirmed: true };
		await view.sendSideChannel(yes);
		expect(sidecar.sentFrames).toEqual([yes]);
		expect(desktop.sentTo(IPC_EVENTS.EXTENSION_UI).at(-1)?.data).toMatchObject({ answeredElsewhere: true });
		await expect(
			pool.routeSideChannel("req-1", { ...yes, confirmed: false }, undefined, desktop.win),
		).rejects.toThrow("[already_answered]");

		const ui: Array<{ id?: string }> = [];
		view.on("extensionUi", (request: { id?: string }) => ui.push(request));
		sidecar.emitExtensionUi("req-2");
		const no = { type: "extension_ui_response", id: "req-2", confirmed: false };
		expect(await pool.routeSideChannel("req-2", no, undefined, desktop.win)).toBe(true);
		expect(ui.at(-1)).toMatchObject({ id: "answered:req-2", method: "cancel", targetId: "req-2" });
		expect(() => view.sendSideChannel({ ...no, confirmed: true })).toThrow("[already_answered]");
		expect(sidecar.sentFrames).toEqual([yes, no]);
	});

	it("ends the device's view when the window closes the tab, before its omp goes", () => {
		const { pool, sidecar, view } = viewed();
		const ended = vi.fn(() => expect(sidecar.disposed).toBe(false));
		view.on(VIEW_ENDED_EVENT, ended);
		pool.releaseTab("tab-a");
		expect(ended).toHaveBeenCalledTimes(1);
		expect(sidecar.disposed).toBe(true);
	});

	// 27 Oct 2026, the owner: a main session's subagents must show at once on the paired device. A device asks the
	// tab's omp for subagent progress through its view; a window here that leaves recomputed the level from the
	// windows alone and could turn the stream off under the device, which then saw no new subagent until it reloaded.
	it("keeps the device's subagent stream when a window here that viewed the tab leaves", async () => {
		const { pool, sidecar, view } = viewed();
		const phone = fakeWindow(2);
		expect(pool.attachViewer(phone.win, "tab-a")).toBe(true);
		await view.rpcClient?.command({ type: "set_subagent_subscription", level: "events" });
		expect(pool.noteSubagentLevel("tab-a", 2, "progress")).toBe("events");
		pool.detachViewer(phone.win, "tab-a");
		expect(sidecar.subagentLevels.at(-1)).toBe("events");
		// The device leaving lets the level fall to what the windows here still ask, never below what the sidebar needs.
		view.dispose();
		expect(sidecar.subagentLevels.at(-1)).toBe("progress");
	});

	// 27 Oct 2026, a DNS outage on this computer: a device viewing a window's tab showed only the red error card while
	// this computer held the turn for its connection, and its Cancel did nothing.
	it("tells the device the window's connection wait live, and a device that joins while it holds", async () => {
		const { pool, view } = viewed();
		const waits: boolean[] = [];
		view.on("awaitingConnection", (awaiting: boolean) => waits.push(awaiting));
		pool.setAwaitingConnection("tab-a", true);
		pool.setAwaitingConnection("tab-a", false);
		pool.setAwaitingConnection("tab-a", true);
		expect(waits).toEqual([true, false, true]);

		const late = pool.viewForDevice("/s/a.jsonl", { deviceId: "pc", name: "PC" }, "Host B");
		const lateWaits: boolean[] = [];
		late?.on("awaitingConnection", (awaiting: boolean) => lateWaits.push(awaiting));
		await Promise.resolve();
		expect(lateWaits).toEqual([true]);
	});

	it("sends the device's Cancel to this computer's resume rules for the window's tab", async () => {
		const { pool, view } = viewed();
		const cancelWait = vi.fn();
		pool.onCancelWait = cancelWait;
		await view.cancelHostWait();
		expect(cancelWait).toHaveBeenCalledWith("tab-a");
	});

	it("tells the device the window's scheduled retry and its call-off, and a device that joins while it holds", async () => {
		const { pool, view } = viewed();
		const retries: unknown[] = [];
		view.on("scheduledRetry", (retry: unknown) => retries.push(retry));
		const retry = { at: 40_000, attempt: 1 };
		pool.setScheduledRetry("tab-a", retry);
		pool.setScheduledRetry("tab-a", undefined);
		expect(retries).toEqual([retry, undefined]);

		pool.setScheduledRetry("tab-a", retry);
		const late = pool.viewForDevice("/s/a.jsonl", { deviceId: "pc", name: "PC" }, "Host B");
		const lateRetries: unknown[] = [];
		late?.on("scheduledRetry", (each: unknown) => lateRetries.push(each));
		await Promise.resolve();
		expect(lateRetries).toEqual([retry]);
	});
});

describe("SidecarPool and a lost core", () => {
	it("keeps one started tab when the acquire reply is lost", () => {
		const { pool, sidecars } = fakePool();
		const { win } = fakeWindow(1);
		pool.onAcquire = (_tab, sidecar) => vi.spyOn(sidecar, "start");
		let startedAtLoss = false;
		pool.onWindowTabsChanged = () => {
			// The core has added and started the tab, but cannot reply to acquire until this hook returns.
			startedAtLoss = sidecars[0]?.started === true;
			pool.onWindowTabsChanged = null;
			core().abandon("drop the acquire reply");
		};

		const acquired = pool.acquire("/a", win, "tab-a");
		expect(startedAtLoss).toBe(true);
		expect(pool.size).toBe(1);
		expect(pool.tabsForWindow(win).map(tab => tab.tabId)).toEqual(["tab-a"]);
		expect(sidecars).toHaveLength(1);
		expect(acquired).toBe(sidecars[0]);
		expect(pool.sidecarForTab(win, "tab-a")).toBe(acquired);
		expect(sidecars[0]?.start).toHaveBeenCalledTimes(1);
		expect(pool.releaseTab("tab-a")).toBe(true);
		expect(sidecars[0]?.disposed).toBe(true);
		expect(pool.size).toBe(0);
	});

	it("resumes the saved session once when the core is lost in onAcquire", () => {
		const { pool, sidecars } = fakePool();
		const owner = fakeWindow(1);
		const sessionPath = "/s/a.jsonl";
		const onAcquire = vi.fn().mockImplementationOnce(() => core().abandon("lost before session registration"));
		pool.onAcquire = onAcquire;

		const acquired = pool.acquire("/a", owner.win, "tab-a", sessionPath);
		expect(onAcquire).toHaveBeenCalledExactlyOnceWith("tab-a", acquired);
		expect(pool.sessionOwner(sessionPath)).toEqual({ tabId: "tab-a", winId: 1 });
		expect(sidecars).toHaveLength(1);
		const [sidecar] = sidecars;
		expect(sidecar?.started).toBe(false);
		expect(sidecar?.restartArgs).toEqual([{ cwd: undefined, sessionPath }]);
		sidecar?.emitAgentEvents(["agent_start"]);
		expect(owner.sentTo(IPC_EVENTS.EVENTS_BATCH).map(entry => entry.data)).toEqual([
			{ tabId: "tab-a", payload: [{ type: "agent_start" }] },
		]);
		expect(pool.releaseTab("tab-a")).toBe(true);
		expect(sidecar?.disposed).toBe(true);
		expect(pool.sessionOwner(sessionPath)).toBeNull();
	});

	it("seeds the next core with the tabs main holds, and its windows keep their tabs", () => {
		const { pool, sidecars } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-a", "/s/a.jsonl");
		pool.acquire("/b", fw.win, "tab-b");
		expect(pool.sessionOwner("/s/a.jsonl")?.tabId).toBe("tab-a");
		sidecars[1]!.emitStatus("ready");
		const before = closeTurn(pool, fw.win, "tab-b");
		// The core is killed as a hub call past its deadline kills it: every instance it ran is gone.
		core().abandon("a test ends the core");
		expect(pool.size).toBe(2);
		expect(pool.tabsForWindow(fw.win).map(tab => [tab.tabId, tab.active === true])).toEqual([
			["tab-a", true],
			["tab-b", false],
		]);
		expect(pool.sidecarForTab(fw.win, "tab-b")).not.toBeNull();
		// The session file the tab was acquired on still names it.
		expect(pool.sessionOwner("/s/a.jsonl")?.tabId).toBe("tab-a");
		const after = closeTurn(pool, fw.win, "tab-b");
		expect(after).toEqual({ ...before, pool: expect.any(Number) });
		expect(after.pool).toBeGreaterThan(before.pool);
		expect(pool.releaseTab("tab-b", before)).toBe(false);
		expect(sidecars[1]!.disposed).toBe(false);
		expect(pool.releaseTab("tab-b", after)).toBe(true);
		expect(pool.size).toBe(1);
	});

	it("keeps who opened each tab through a lost core, for the devices' list and the next layout", () => {
		const { pool } = fakePool();
		const fw = fakeWindow(1);
		pool.acquire("/a", fw.win, "tab-boss", "/sessions/boss.jsonl");
		pool.acquire("/wt/x", fw.win, "tab-child", "/sessions/child.jsonl");
		pool.setTabOpener("tab-child", "tab-boss");
		// Restored from a layout: only the opener's file is known.
		pool.restoreLayout(fakeWindow(2).win, {
			version: 1,
			activeIndex: 0,
			tabs: [{ cwd: "/wt/y", kind: "agent", sessionPath: "/sessions/old.jsonl", openedBy: "/sessions/boss.jsonl" }],
		});
		const openers = [
			["/sessions/child.jsonl", "/sessions/boss.jsonl"],
			["/sessions/old.jsonl", "/sessions/boss.jsonl"],
		];
		expect([...pool.sessionOpeners()]).toEqual(openers);

		core().abandon("a test ends the core");
		expect([...pool.sessionOpeners()]).toEqual(openers);
		expect(pool.tabsForWindow(fw.win).find(tab => tab.tabId === "tab-child")).toMatchObject({
			openedBy: "tab-boss",
			openedBySession: "/sessions/boss.jsonl",
		});
		expect(pool.tabLayoutForWindow(fw.win)?.tabs.map(tab => tab.openedBy)).toEqual([
			undefined,
			"/sessions/boss.jsonl",
		]);
	});

	it("lists a tab's resume handle and reopens a closed Antigravity tab on its backend and journal", () => {
		const agy = { kind: "provider_cli" as const, provider: "antigravity" as const };
		const spawned: Array<{ fresh: boolean; backend: unknown; resumeHandle: unknown }> = [];
		const sidecars: FakeSidecar[] = [];
		const pool = new SidecarPool(
			(cwd, _kind, fresh, _device, _tab, _web, _bot, _parent, _wsl, backend, resumeHandle) => {
				spawned.push({ fresh, backend, resumeHandle });
				const sidecar = Object.assign(new FakeSidecar(cwd), { backend: backend ?? undefined });
				sidecars.push(sidecar);
				return sidecar as unknown as SidecarLike;
			},
		);
		const fw = fakeWindow(1);
		pool.acquire("/repo", fw.win, "tab-other");
		pool.acquire(
			"/repo",
			fw.win,
			"tab-agy",
			undefined,
			"agent",
			undefined,
			true,
			false,
			false,
			undefined,
			undefined,
			undefined,
			undefined,
			agy,
		);
		// A first message agy refused: the turn end hands the tab only its Momo journal id.
		const pending = { backend: agy, nativeId: "momo-pending-0a1b", cwd: "/repo" };
		sidecars[1]?.emit("resumeHandle", pending);
		const listed = pool.tabsForWindow(fw.win).find(tab => tab.tabId === "tab-agy");
		expect(listed).toMatchObject({ backend: agy, resumeHandle: pending });
		expect(pool.releaseTab("tab-agy")).toBe(true);

		pool.acquire(
			"/repo",
			fw.win,
			"tab-reopened",
			"momo-pending-0a1b",
			"agent",
			undefined,
			false,
			false,
			false,
			undefined,
			undefined,
			undefined,
			undefined,
			listed?.backend,
			listed?.resumeHandle,
		);
		expect(spawned.at(-1)).toEqual({ fresh: false, backend: agy, resumeHandle: pending });
	});

	it("preserves each tab's active CLI backend across core reseed so re-selecting it is a no-op", () => {
		const claude = { kind: "provider_cli" as const, provider: "claude_code" as const };
		const switchSpy = vi.fn();
		const pool = new SidecarPool(cwd => {
			const sc = Object.assign(new FakeSidecar(cwd), {
				backend: claude,
				switchBackend: switchSpy,
			});
			return sc as unknown as SidecarLike;
		});
		const fw = fakeWindow(1);
		pool.acquire("/repo", fw.win, "tab-cli");
		expect(pool.tabsForWindow(fw.win)[0]?.backend).toEqual(claude);

		core().abandon("a test ends the core to trigger reseed");

		expect(pool.tabsForWindow(fw.win)[0]?.backend).toEqual(claude);
		// R11 P2-9: a no-op says so ("unchanged"), so main neither commits nor stages anything.
		expect(pool.setTabBackend(fw.win, "tab-cli", claude)).toBe("unchanged");
		expect(switchSpy).not.toHaveBeenCalled();
	});
});

describe("the core's page sends (C4, docs/rust-node-removal.md)", () => {
	/** The pool's own pushes: each is an item main forwards today, and the core sends the same beside it. */
	const POOL_CHANNELS = new Set<string>([IPC_EVENTS.TAB_STATUS, IPC_EVENTS.TAB_LIST_CHANGED, IPC_EVENTS.EXTENSION_UI]);

	it("sends every window the pool's pushes main sends it, in the same order and the same JSON", async () => {
		const { pool, sidecars } = fakePool();
		const windows = [fakeWindow(901), fakeWindow(902)];
		const fromCore = new Map<number, Array<{ channel: string; data: unknown }>>(
			windows.map(w => [w.win.webContents.id, []]),
		);
		const fromMain = () =>
			new Map(
				windows.map(w => [
					w.win.webContents.id,
					w.sent
						.filter(entry => POOL_CHANNELS.has(entry.channel))
						.map(entry => ({ channel: entry.channel, data: JSON.parse(JSON.stringify(entry.data)) })),
				]),
			);
		// The pool's calls are synchronous, so main has sent everything once the steps ran; the core's frames come over
		// another connection and may trail them. Compared whenever either moves after that.
		let ran = false;
		const same = Promise.withResolvers<void>();
		const check = () => {
			if (!ran) return;
			const main = fromMain();
			if ([...main].every(([id, sent]) => JSON.stringify(fromCore.get(id)) === JSON.stringify(sent))) same.resolve();
		};
		for (const w of windows) {
			const contents = w.win.webContents;
			const send = contents.send;
			contents.send = (channel: string, data: unknown) => {
				send(channel, data);
				check();
			};
		}
		let lastWindowPush = 0;
		const off = core().on("page.push", data => {
			const push = data as { win: number; ch: string; data: unknown; pushed: number };
			if (fromCore.has(push.win)) lastWindowPush = push.pushed;
			fromCore.get(push.win)?.push({ channel: push.ch, data: push.data });
			check();
		});
		try {
			const [one, two] = windows as [FakeWindow, FakeWindow];
			pool.acquire("/a", one.win, "tab-a");
			pool.acquire("/b", one.win, "tab-b");
			sidecars[0]!.emitStatus("ready");
			pool.attachViewer(two.win, "tab-a");
			sidecars[0]!.emitExtensionUi("ask-1");
			sidecars[1]!.emitStatus("ready");
			expect(pool.releaseTab("tab-b")).toBe(true);
			pool.detachViewer(two.win, "tab-a");
			// Snapshot main's fence synchronously, before Node gets a turn to read the owner's page.push events.
			const after = core().pageFence;
			ran = true;
			check();
			await same.promise;
			const main = fromMain();
			expect(new Set(main.get(901)!.map(entry => entry.channel))).toEqual(POOL_CHANNELS);
			expect(main.get(902)!.length).toBeGreaterThan(0);
			expect(fromCore).toEqual(main);
			expect(lastWindowPush).toBeGreaterThan(0);
			expect(after?.generation).toBe(core().generation);
			expect(after?.pushed).toBeGreaterThanOrEqual(lastWindowPush);
		} finally {
			off();
		}
	});

	it("keeps two-phase pendingStart tokens per-request, protects closeSessionTab, preserves preparing siblings and busy transitions, and clears dispatched tokens on promptResult agentInvoked:false", async () => {
		const { pool, sidecars } = fakePool();
		const win = fakeWindow(910).win;
		pool.acquire("/repo", win, "tab-pending", "/s/pending.jsonl");
		const sidecar = sidecars[0]!;
		sidecar.emitStatus("ready");

		const activities: TabActivity[] = [];
		let runningChanges = 0;
		pool.observeTabs(activity => activities.push(activity));
		pool.onRunningChange = () => {
			runningChanges++;
		};

		// Preparing token blocks releaseTab(rejectIfBusy), sessionRunning, and closeSessionTab while real busy() stays false.
		const first = pool.beginPendingStart("tab-pending");
		expect(pool.tabFacts("tab-pending")?.busy).toBe(false);
		expect(pool.sessionRunning("/s/pending.jsonl")).toBe(true);
		expect(pool.releaseTab("tab-pending", undefined, undefined, true)).toBe(false);
		expect(await pool.closeSessionTab("/s/pending.jsonl")).toBe(false);

		// Sidecar starting -> ready while preparing must not wipe the preparing token.
		sidecar.emitStatus("starting");
		sidecar.emitStatus("ready");
		expect(pool.sessionRunning("/s/pending.jsonl")).toBe(true);

		// Dispatch first while a sibling stays in async prep; agent_start clears only dispatched first and fires busy transition.
		first.dispatch();
		const siblingPrep = pool.beginPendingStart("tab-pending");
		const beforeChanges = runningChanges;
		sidecar.emitEvents([{ type: "agent_start" }]);
		expect(pool.tabFacts("tab-pending")?.busy).toBe(true);
		expect(runningChanges).toBeGreaterThan(beforeChanges);
		expect(activities).toContainEqual({ type: "busy", tabId: "tab-pending" });

		// Finish first turn: siblingPrep (still preparing) must survive agent_start and stale first.cancel().
		sidecar.emitEvents([{ type: "agent_end", messages: [] }]);
		expect(pool.tabFacts("tab-pending")?.busy).toBe(false);
		first.cancel();
		expect(pool.sessionRunning("/s/pending.jsonl")).toBe(true);
		expect(pool.releaseTab("tab-pending", undefined, undefined, true)).toBe(false);
		expect(await pool.closeSessionTab("/s/pending.jsonl")).toBe(false);
		siblingPrep.cancel();
		expect(pool.sessionRunning("/s/pending.jsonl")).toBe(false);

		// Deferred prompt_result with agentInvoked: false clears ONLY a dispatched token whose bound
		// request id exactly matches — never removing another dispatched token or falling back on missing/unmatched ids.
		const dispatchedA = pool.beginPendingStart("tab-pending");
		dispatchedA.dispatch("gui-m-101");
		const dispatchedB = pool.beginPendingStart("tab-pending");
		dispatchedB.dispatch("gui-m-102");
		const stillPreparing = pool.beginPendingStart("tab-pending");

		// Deliver B's early prompt_result(agentInvoked=false) plus id-less and unmatched frames -> A stays protected!
		sidecar.emit("promptResult", { type: "prompt_result", id: "gui-m-102", agentInvoked: false });
		sidecar.emit("promptResult", { type: "prompt_result", agentInvoked: false });
		sidecar.emit("promptResult", { type: "prompt_result", id: "gui-m-unmatched", agentInvoked: false });
		stillPreparing.cancel();
		expect(pool.sessionRunning("/s/pending.jsonl")).toBe(true);
		expect(pool.releaseTab("tab-pending", undefined, undefined, true)).toBe(false);

		// Once A's matching prompt_result(agentInvoked=false) arrives, the tab becomes idle and closeable.
		sidecar.emit("promptResult", { type: "prompt_result", id: "gui-m-101", agentInvoked: false });
		expect(pool.sessionRunning("/s/pending.jsonl")).toBe(false);
		expect(pool.releaseTab("tab-pending", undefined, undefined, true)).toBe(true);
	});
});
