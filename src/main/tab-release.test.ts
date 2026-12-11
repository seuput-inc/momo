import { EventEmitter } from "node:events";
import { mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { IPC_COMMANDS, IPC_EVENTS } from "../shared/ipc-types";
import { CorePort } from "./core/ports";
import { core } from "./core/process";
import { TAB_EVENT } from "./remote/app-protocol";
import type { HostConnection } from "./remote/host-server";
import { DevicesRig } from "./remote/test-devices";
import { SidecarManager } from "./sidecar";
import { SidecarPool } from "./sidecar-pool";
import type { SidecarLike } from "./sidecar-types";
import { ANSWERS_COMMANDS, RM_TEMP, writeFakeOmp } from "./test-fake-omp";
import { testOmpAccount } from "./test-omp-account";
import { BlobStore } from "./web/blobs";
import type { ClientWindow } from "./web/client-window";
import type { FileEditTarget } from "./web/file-edit-reports";
import { IPC_POLICY } from "./web/ipc-policy";
import type { CoreIpcPortCall } from "./web/ipc-registry";
import { WebWindows } from "./web/web-client-window";
import { TestRouterHost } from "./web/ws-router-test-rig";

// The core this file starts hands main a copy of each push it sends to pages (`pages.rs`): no shell serves the
// test's windows, so the pool delivers the copy to them.
process.env.MOMO_TEST_PAGES_ECHO = "1";

const PAGE: FileEditTarget = { host: 1, device: "phone" };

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
	it("checks the saved identity, releases the tab, and tells the window without asking main", async () => {
		// The core ends a released tab's terminals itself (`pool::windows` → `ipc::terminal::tab_released`), so main's
		// port records anything the close would still ask it.
		const asked: unknown[] = [];
		const port = new CorePort(
			new Proxy(
				{},
				{ get: (_, method) => (call: CoreIpcPortCall) => void asked.push({ [String(method)]: call.args?.[0] }) },
			),
		);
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

			// Unsaved-worker cleanup keeps a worker that now has a session file.
			const before = owner.closedLists().length;
			expect(await close({ win: 1, tab: "tab-a", unlessDirty: PAGE, requireUnsaved: true })).toBe(false);
			expect(asked).toEqual([]);
			expect(owner.closedLists()).toHaveLength(before);
			expect(pool.sidecarOf("tab-a")).toBeTruthy();

			// An unreadable guard keeps the tab.
			asked.length = 0;
			expect(await close({ win: 1, tab: "tab-a", unlessDirty: { host: "x" } })).toBe(false);
			expect(asked).toHaveLength(0);
			expect(pool.sidecarOf("tab-a")).toBeTruthy();

			// Released (the core ends its terminals), then the window hears it with the rest of its list.
			asked.length = 0;
			expect(await close({ win: 1, tab: "tab-a", unlessDirty: PAGE })).toBe(true);
			expect(asked).toEqual([]);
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

it("fences a guarded window close across a paired host's reply", async () => {
	const rig = new DevicesRig();
	const { a, b, hostId } = await rig.connected();
	const owner = recordingWindow(1);
	const closed = vi.fn();
	const port = new CorePort({ closed });
	await core().call("tabs.ipcPort", { port: port.id });
	await core().call("ipc.start", { policy: IPC_POLICY });
	const pool: SidecarPool = new SidecarPool((cwd, kind, fresh, device, tab) => {
		if (!device) return new IdleSidecar(cwd) as unknown as SidecarLike;
		return a.devices.createSidecar(device, tab, cwd, kind, fresh, undefined, undefined, undefined, undefined, {
			instance: () => pool.coreInstance(),
			tab,
			forward: {},
		});
	});
	const requests: unknown[] = [];
	let reply = Promise.withResolvers<boolean>();
	b.services.call.mockImplementation(async (_peer, method, params) => {
		if (method === "tab.closeIfIdle") {
			requests.push(params);
			return reply.promise;
		}
		return {};
	});
	function windowClose() {
		return core()
			.call<{ value: boolean }>("ipc.call", {
				channel: "tab:close",
				dir: "invoke",
				caller: { key: "w1", window: 1, connId: null, deviceId: null },
				args: [{ tabId: "remote", rejectIfBusy: true }],
			})
			.then(answer => answer.result.value);
	}
	const acquire = () =>
		pool.acquire("/work", owner.win, "remote", undefined, "agent", undefined, true, false, true, undefined, hostId);
	try {
		expect(acquire()).toBeTruthy();
		const refused = windowClose();
		await vi.waitFor(() => expect(requests).toEqual([{ rtab: "remote" }]));
		reply.resolve(false);
		expect(await refused).toBe(false);
		expect(pool.sidecarOf("remote")).toBeTruthy();
		reply = Promise.withResolvers<boolean>();
		const replaced = windowClose();
		await vi.waitFor(() => expect(requests).toHaveLength(2));
		pool.releaseTab("remote");
		const replacement = acquire();
		reply.resolve(true);
		expect(await replaced).toBe(false);
		expect(pool.sidecarOf("remote")).toBe(replacement);
		expect(await windowClose()).toBe(true);
		expect(pool.sidecarOf("remote")).toBeFalsy();
		expect(closed).not.toHaveBeenCalled();
	} finally {
		reply.resolve(false);
		pool.releaseTab("remote");
		port.close();
		await rig.dispose();
	}
});

it("reads an owned worktree's live policy on the lane before disposal", async () => {
	const dir = await realpath(await mkdtemp(join(tmpdir(), "momo-tab-close-")));
	const accountId = await testOmpAccount();
	const settings = { onStart: "create", onExit: "remove", eligible: true };
	const bin = await writeFakeOmp(
		dir,
		[
			'import { createServer } from "node:net";',
			'import { createInterface } from "node:readline";',
			'import { existsSync, writeFileSync, watchFile, unwatchFile } from "node:fs";',
			'createServer(socket => createInterface({input: socket}).on("line", async line => {',
			"  const {id, method} = JSON.parse(line);",
			'  if (method === "worktree_lifecycle_settings" && !existsSync("answer-policy")) {',
			'    const answer = new Promise(resolve => watchFile("answer-policy", {interval: 20}, current => { if (current.size) resolve(); }));',
			'    writeFileSync("policy-read", method);',
			'    await answer; unwatchFile("answer-policy");',
			"  }",
			`  socket.write(JSON.stringify({id, ok: true, result: method === "worktree_lifecycle_settings" ? ${JSON.stringify(settings)} : {}}) + String.fromCharCode(10));`,
			'})).listen(process.env.MOMO_BRIDGE, () => console.log(JSON.stringify({type: "ready", protocolVersion: 1, supportedProtocolVersions: [1]})));',
			ANSWERS_COMMANDS,
			'process.stdin.on("end", () => process.exit(0));',
		].join("\n"),
	);
	const sidecar = new SidecarManager({
		cwd: dir,
		bridgeDir: dir,
		fresh: true,
		accountId,
		omp: async () => ({
			ok: true,
			runtime: { bin, version: "19.2.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
		}),
	});
	const pool = new SidecarPool(() => sidecar);
	const events: unknown[] = [];
	pool.worktreeLifecycle = { owns: () => true, applyExitSettings: (tab, read) => events.push([tab, read]) };
	pool.onTabReleased = () => {
		events.push("released");
	};
	const terminals = vi.fn();
	const port = new CorePort({ closed: terminals });
	try {
		await core().call("tabs.ipcPort", { port: port.id });
		pool.acquire(dir, recordingWindow(1).win, "local-policy");
		await vi.waitFor(() => expect(sidecar.status).toBe("ready"), { timeout: 15000 });
		expect(
			pool.bindWorktree("local-policy", { name: "wt", branch: "wt", path: dir, baseCwd: dir, lifecycle: true }),
		).toBe(true);
		const cleanup = core().call("tabs.agentClose", { win: 1, tab: "local-policy", requireUnsaved: true });
		await vi.waitFor(async () => {
			expect(await readFile(join(dir, "policy-read"), "utf8")).toBe("worktree_lifecycle_settings");
		});
		pool.noteSessionFile("local-policy", join(dir, "saved.jsonl"));
		await writeFile(join(dir, "answer-policy"), "ready");
		expect((await cleanup).result).toBe(false);
		expect(pool.sidecarOf("local-policy")).toBe(sidecar);
		await vi.waitFor(() => expect(events).toEqual([["local-policy", settings]]));
		events.length = 0;
		const closed = await core().call("tabs.agentClose", { win: 1, tab: "local-policy" });
		expect(closed.result).toBe(true);
		// The core ends the tab's terminals itself; main's port is no longer asked to.
		expect(events).toEqual([["local-policy", settings], "released"]);
		expect(terminals).not.toHaveBeenCalled();
	} finally {
		pool.releaseTab("local-policy");
		await pool.whenTabExited("local-policy");
		port.close();
		await rm(dir, RM_TEMP);
	}
});

it("guards the host request and the removal on either side of a delayed host acknowledgement", async () => {
	const rig = new DevicesRig();
	const { a, b, hostId } = await rig.connected();
	const owner = recordingWindow(1);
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
	if (!page) throw new Error("test page failed to attach");
	let reportId = 0;
	const report = (dirtyTabId: string | null) =>
		page.receive(
			JSON.stringify({ t: "inv", id: ++reportId, ch: IPC_COMMANDS.FILE_EDIT_REPORT, a: [{ dirtyTabId }] }),
		);
	const pool: SidecarPool = new SidecarPool((cwd, kind, fresh, _device, tab) =>
		a.devices.createSidecar(hostId, tab, cwd, kind, fresh, undefined, undefined, undefined, undefined, {
			instance: () => pool.coreInstance(),
			tab,
			forward: {},
		}),
	);
	const calls: unknown[] = [];
	const reply = Promise.withResolvers<boolean>();
	const started = Promise.withResolvers<HostConnection>();
	b.services.call.mockImplementation(async (_peer, method, params, conn) => {
		if (method === "tab.open") return { cwd: "/work", kind: "agent", attached: false };
		if (method === "tab.start") started.resolve(conn as HostConnection);
		if (method === "tab.close") {
			calls.push(params);
			return reply.promise;
		}
		return {};
	});
	const closed = vi.fn();
	const port = new CorePort({ closed });
	try {
		await core().call("tabs.ipcPort", { port: port.id });
		pool.acquire("/work", owner.win, "turn", undefined, "agent", undefined, true, false, false, undefined, hostId);
		const hostTurn = { omp: "omp-1", turn: 0 };
		(await started.promise).emit(TAB_EVENT, {
			rtab: "turn",
			name: "status",
			arg: {
				status: "ready",
				statusPayload: {},
				processAlive: true,
				cwd: "/work",
				kind: "agent",
				omp: hostTurn.omp,
				hostTurn,
			},
		});
		await vi.waitFor(() => expect(pool.tabsForWindow(owner.win)[0]?.closeTurn?.host).toEqual(hostTurn));
		const turn = pool.tabsForWindow(owner.win)[0]?.closeTurn;
		if (!turn) throw new Error("no idle close turn");
		const close = (expectedTurn: typeof turn) =>
			core()
				.call("tabs.agentClose", {
					win: 1,
					tab: "turn",
					expectedTurn,
					unlessDirty: { host: host.router.host, device: "phone" },
				})
				.then(a => a.result);
		await report("turn");
		expect(await close(turn)).toBe(false);
		await report(null);
		expect(await close({ ...turn, entry: turn.entry + 1 })).toBe(false);
		expect(calls).toEqual([]);
		const pending = close(turn);
		await vi.waitFor(() => expect(calls).toEqual([{ rtab: "turn", expectedTurn: hostTurn }]));
		await report("turn");
		reply.resolve(true);
		expect(await pending).toBe(false);
		expect(pool.sidecarOf("turn")).toBeTruthy();
		await report(null);
		expect(await close(turn)).toBe(true);
		expect(calls).toHaveLength(1);
		expect(pool.sidecarOf("turn")).toBeFalsy();
		expect(closed).not.toHaveBeenCalled();
	} finally {
		reply.resolve(false);
		pool.releaseTab("turn");
		port.close();
		await page.dispose();
		await rig.dispose();
	}
});
