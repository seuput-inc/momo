import { EventEmitter } from "node:events";
import { describe, expect, it } from "vitest";
import { type AutoCloseTurn, type HostCloseTurn, IPC_EVENTS } from "../shared/ipc-types";
import { CorePort } from "./core/ports";
import { core } from "./core/process";
import { SidecarPool } from "./sidecar-pool";
import type { SidecarLike } from "./sidecar-types";
import { prepareTabClose, type TabReleaseDeps } from "./tab-release";
import type { ClientWindow } from "./web/client-window";
import type { FileEditTarget } from "./web/file-edit-reports";
import type { CoreIpcPortCall } from "./web/ipc-registry";

// The core this file starts hands main a copy of each push it sends to pages (`pages.rs`): no shell serves the
// test's windows, so the pool delivers the copy to them.
process.env.MOMO_TEST_PAGES_ECHO = "1";

const PAGE: FileEditTarget = { host: 1, device: "phone" };

const win = (id: number): ClientWindow => ({
	webContents: { id, send: () => undefined },
	isDestroyed: () => false,
	once: () => undefined,
	removeListener: () => undefined,
});

function rig(
	options: {
		owns?: boolean;
		hosted?: boolean;
		duringExitPolicy?: () => void;
		canRelease?: (turn?: AutoCloseTurn) => boolean;
		closeHostTurn?: (turn: HostCloseTurn | null) => Promise<boolean>;
		closeHostIfIdle?: () => Promise<boolean>;
	} = {},
) {
	const steps: string[] = [];
	/** What the page's live connections report of the tab, as the core's router keeps it. */
	const page = { dirty: false };
	const sidecar = { closeHostTurn: options.closeHostTurn, closeHostIfIdle: options.closeHostIfIdle };
	const deps: TabReleaseDeps = {
		sidecarPool: {
			sidecarForTab: () => (options.owns === false ? null : (sidecar as never)),
			isHostedView: () => options.hosted === true,
			canReleaseTab: (_tabId, turn) => options.canRelease?.(turn) ?? true,
			fileEdits: () => (page.dirty ? "dirty" : "clean"),
		},
		worktreeLifecycle: {
			refreshExitPolicy: async tabId => {
				steps.push(`exit-policy:${tabId}`);
				await Promise.resolve();
				options.duringExitPolicy?.();
			},
		},
	};
	return { deps, steps, page };
}

describe("prepareTabClose (the core's `tab:close` asks it as `prepareClose`)", () => {
	it("re-reads the exit policy and lets the pool release the tab", async () => {
		const { deps, steps } = rig();
		expect(await prepareTabClose(deps, win(-1), "t1")).toBe(true);
		expect(await prepareTabClose(deps, win(-1), "t1", { rejectIfBusy: true })).toBe(true);
		expect(steps).toEqual(["exit-policy:t1", "exit-policy:t1"]);
	});

	it("refuses a tab the window does not hold", async () => {
		const { deps, steps } = rig({ owns: false });
		expect(await prepareTabClose(deps, win(-1), "t1")).toBe(false);
		expect(steps).toEqual([]);
	});

	it("asks a paired host to close its idle tab only on rejectIfBusy, and says so", async () => {
		const asked: string[] = [];
		const idle = rig({
			hosted: true,
			closeHostIfIdle: async () => {
				asked.push("host-idle-check");
				return true;
			},
		});
		expect(await prepareTabClose(idle.deps, win(-1), "t1")).toBe(true);
		expect(asked).toEqual([]);
		expect(await prepareTabClose(idle.deps, win(-1), "t1", { rejectIfBusy: true })).toBe("hostClosed");
		expect(asked).toEqual(["host-idle-check"]);
		expect(idle.steps).toEqual([]);

		const busy = rig({ hosted: true, closeHostIfIdle: async () => false });
		expect(await prepareTabClose(busy.deps, win(-1), "t1", { rejectIfBusy: true })).toBe(false);
	});

	it("refuses when the tab's sidecar was replaced while its paired host closed it", async () => {
		const { deps } = rig({
			hosted: true,
			closeHostIfIdle: async () => {
				deps.sidecarPool.sidecarForTab = () => ({}) as never;
				return true;
			},
		});
		expect(await prepareTabClose(deps, win(-1), "t1", { rejectIfBusy: true })).toBe(false);
	});
});

describe("prepareTabClose for an agent's close (the core's `tabs.agentClose` asks it as `prepareClose`)", () => {
	const turn = (n: number) => ({ pool: 1, entry: 1, turn: n });
	const hostTurn = { pool: 1, entry: 2, turn: 3, host: { omp: "host-spawn", turn: 7 } };

	it("keeps a paired device's worktree out of it", async () => {
		const { deps, steps } = rig({ hosted: true });
		expect(await prepareTabClose(deps, win(-1), "t1", { unlessDirty: PAGE })).toBe(true);
		expect(steps).toEqual([]);
	});

	it("refuses once the close is no longer wanted after the exit-policy read", async () => {
		let unsaved = true;
		const { deps, steps } = rig({ duringExitPolicy: () => (unsaved = false) });
		expect(await prepareTabClose(deps, win(-1), "t1", { stillUnsaved: () => unsaved })).toBe(false);
		expect(steps).toEqual(["exit-policy:t1"]);
	});

	it("lets the core's release judge a turn without a paired host", async () => {
		const { deps } = rig({ canRelease: () => false });
		expect(await prepareTabClose(deps, win(-1), "t1", { expectedTurn: turn(1) })).toBe(true);
	});

	it("does not ask the host to close a locally stale turn, even if the host would accept", async () => {
		const { deps, steps } = rig({
			canRelease: () => false,
			closeHostTurn: () => {
				throw new Error("unexpected host close");
			},
		});
		expect(await prepareTabClose(deps, win(-1), "t1", { expectedTurn: turn(2) })).toBe(false);
		expect(steps).toEqual(["exit-policy:t1"]);
	});

	it("does not ask the host to close a turn while the page names the tab dirty", async () => {
		const { deps, page } = rig({
			closeHostTurn: () => {
				throw new Error("unexpected host close");
			},
		});
		page.dirty = true;
		expect(await prepareTabClose(deps, win(-1), "t1", { expectedTurn: hostTurn, unlessDirty: PAGE })).toBe(false);
	});

	it.each(["refused", "replaced", "accepted"] as const)(
		"lets the core release only after the host accepted and the tab kept its sidecar: %s",
		async outcome => {
			const sent = Promise.withResolvers<HostCloseTurn | null>();
			const reply = Promise.withResolvers<boolean>();
			const { deps } = rig({
				closeHostTurn: next => {
					sent.resolve(next);
					return reply.promise;
				},
			});
			const prepared = prepareTabClose(deps, win(-1), "t1", { expectedTurn: hostTurn, unlessDirty: PAGE });
			expect(await sent.promise).toEqual(hostTurn.host);
			if (outcome === "replaced") deps.sidecarPool.sidecarForTab = () => ({}) as never;
			reply.resolve(outcome !== "refused");
			expect(await prepared).toBe(outcome === "accepted");
		},
	);
});

/** A tab's sidecar as far as acquiring and releasing it goes. */
class IdleSidecar extends EventEmitter {
	status = "asleep";
	statusFromLink = false;
	readonly rpcClient = {
		command: async (command: { type: string }) => ({
			type: "response",
			command: command.type,
			success: true,
			data: {},
		}),
	};
	constructor(public cwd: string) {
		super();
	}
	adoptCwd = () => false;
	start = () => undefined;
	sleep = () => undefined;
	restart = () => undefined;
	kill = () => undefined;
	reloadExtensions = async () => undefined;
	setShown = () => undefined;
	setStartGate = () => undefined;
	sendSideChannel = () => undefined;
	whenExited = () => Promise.resolve();
	dispose(): void {
		this.removeAllListeners();
	}
}

function recordingWindow(id: number) {
	const sent: Array<{ channel: string; data: unknown }> = [];
	const contents = { id, send: (channel: string, data: unknown) => void sent.push({ channel, data }) };
	const win: ClientWindow = {
		webContents: contents,
		isDestroyed: () => false,
		once: () => undefined,
		removeListener: () => undefined,
	};
	return { win, closedLists: () => sent.filter(entry => entry.channel === IPC_EVENTS.TAB_LIST_CHANGED) };
}

describe("tabs.agentClose (an agent's close, through the core)", () => {
	it("asks main to prepare it, releases the tab, has main close its terminals, and tells the window", async () => {
		const asked: unknown[] = [];
		let prepared: boolean | "hostClosed" = false;
		const port = new CorePort({
			prepareClose: (call: CoreIpcPortCall) => {
				asked.push({ prepareClose: call.args?.[0], window: call.caller?.window });
				return prepared;
			},
			closed: (call: CoreIpcPortCall) => void asked.push({ closed: call.args?.[0], window: call.caller?.window }),
		});
		await core().call("tabs.ipcPort", { port: port.id });
		const pool = new SidecarPool(cwd => new IdleSidecar(cwd) as unknown as SidecarLike);
		const owner = recordingWindow(1);
		const viewer = recordingWindow(2);
		pool.acquire("/a", owner.win, "tab-a", "/sessions/agent-close-a.jsonl");
		pool.acquire("/b", owner.win, "tab-b", "/sessions/agent-close-b.jsonl");
		expect(pool.attachViewer(viewer.win, "tab-a")).toBe(true);
		const close = async (params: object) => (await core().call<boolean>("tabs.agentClose", params)).result;
		try {
			// A viewer only leaves the tab, without asking main, and hears it.
			expect(await close({ win: 2, tab: "tab-a" })).toBe(true);
			expect(asked).toEqual([]);
			expect(viewer.closedLists().at(-1)?.data).toMatchObject({ closed: ["tab-a"] });
			expect(pool.sidecarOf("tab-a")).toBeTruthy();

			// Main refuses: the tab stays, no terminals close, the window hears nothing.
			const before = owner.closedLists().length;
			expect(await close({ win: 1, tab: "tab-a", unlessDirty: PAGE, check: 4 })).toBe(false);
			expect(asked).toEqual([{ prepareClose: { tabId: "tab-a", unlessDirty: PAGE, check: 4 }, window: 1 }]);
			expect(owner.closedLists()).toHaveLength(before);
			expect(pool.sidecarOf("tab-a")).toBeTruthy();

			// A guard the core cannot read keeps the tab even after main prepared it.
			asked.length = 0;
			prepared = true;
			expect(await close({ win: 1, tab: "tab-a", unlessDirty: { host: "x" } })).toBe(false);
			expect(asked).toHaveLength(1);
			expect(pool.sidecarOf("tab-a")).toBeTruthy();

			// Prepared: released, terminals closed, then the window hears it with the rest of its list.
			asked.length = 0;
			expect(await close({ win: 1, tab: "tab-a", unlessDirty: PAGE })).toBe(true);
			expect(asked).toEqual([
				{ prepareClose: { tabId: "tab-a", unlessDirty: PAGE }, window: 1 },
				{ closed: { tabId: "tab-a" }, window: 1 },
			]);
			expect(pool.sidecarOf("tab-a")).toBeFalsy();
			expect(owner.closedLists().at(-1)?.data).toEqual({ tabs: pool.tabsForWindow(owner.win), closed: ["tab-a"] });

			// Another window's tab, or no tab: refused without asking main.
			asked.length = 0;
			expect(await close({ win: 2, tab: "tab-b" })).toBe(false);
			expect(await close({ win: 1, tab: "tab-a" })).toBe(false);
			expect(asked).toEqual([]);
		} finally {
			pool.releaseTab("tab-b");
			port.close();
		}
	});
});
