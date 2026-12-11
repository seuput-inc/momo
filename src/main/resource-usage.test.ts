/**
 * The Resources popover: a memory read names each live session with its tab's title and the workspaces
 * this computer knows; a disk measurement runs once at a time, the kept one is read from disk once, and a failed one
 * says why while the kept answer stays.
 */
import { describe, expect, it, vi } from "vitest";
import hostReading from "../../native/momo/crates/agent/src/procs/host-reading.json";
import type { ResourceUsage, SpaceSnapshot } from "../shared/ipc-types";
import { machineResources } from "../shared/machine-resources";
import { hub } from "./core/hub";
import { CorePort } from "./core/ports";
import { core } from "./core/process";
import { MachineResourcesSchema } from "./remote/app-protocol";
import { ResourceUsageService, readResources } from "./resource-usage";
import { IPC_POLICY } from "./web/ipc-policy";

const GB = 1024 ** 3;
/** One workspace with one chat, the app and nothing left by closed sessions. */
function usage(): ResourceUsage {
	const session = {
		tag: "a".repeat(32),
		backend: { kind: "omp" as const },
		cpuPercent: 3,
		totalBytes: GB,
		ompBytes: GB,
		childrenBytes: 0,
		stockWorkerBytes: 0,
		totalCpuMs: 10,
		processCount: 1,
		childCount: 0,
		stockWorkerCount: 0,
		hasBlockingChildren: false,
		overBudget: false,
		topProcesses: [{ pid: 41, ppid: 1, name: "bun", bytes: GB, omp: true, cpuPercent: 3 }],
		history: [GB],
	};
	return {
		systemBytes: 16 * GB,
		availableBytes: 6 * GB,
		agentBytes: GB,
		terminalBytes: 0,
		ptys: [],
		groups: [{ key: "/w", name: "w", bots: false, cpuPercent: 3, bytes: GB, workspaces: [0] }],
		sampledAtMs: 7,
		totalBytes: 2 * GB,
		workspaces: [
			{
				path: "/w",
				name: "w",
				known: true,
				cpuPercent: 3,
				bytes: GB,
				cpuMs: 10,
				processCount: 1,
				sessions: [session],
				history: [GB],
			},
		],
		app: { cpuPercent: 1.5, bytes: GB, processCount: 2, topProcesses: [], history: [] },
		closed: { cpuPercent: null, bytes: 0, processCount: 0, groups: [], history: [] },
		history: [],
		ms: 4,
	};
}

function snapshot(paths: string[]): SpaceSnapshot {
	return {
		version: 1,
		analysis: {
			scannedAt: 1,
			totalBytes: 0,
			reclaimableBytes: 0,
			worktreeCount: paths.length,
			scannedWorktreeCount: paths.length,
			unavailableWorktreeCount: 0,
			repos: [],
			worktrees: paths.map(path => ({
				id: path,
				path,
				repo: "/r",
				repoName: "r",
				main: path === "/r",
				status: "ok",
				scannedAt: 1,
				sizeBytes: 1,
				reclaimableBytes: 0,
				skippedEntryCount: 0,
				topLevelItems: [],
				omittedTopLevelItemCount: 0,
				omittedTopLevelSizeBytes: 0,
				ms: 1,
			})),
			ms: 1,
		},
	};
}

function service(call: (method: string, params: unknown) => Promise<unknown>) {
	const log = vi.fn();
	const targets = vi.fn(async () => [{ id: "/r", path: "/r", main: true }]);
	const usage = new ResourceUsageService({
		terminalHost: () => "test-worker",
		userData: "/profile",
		ompSessions: () => "/agent/sessions",
		sessions: () => [
			{ tag: "a".repeat(32), cwd: "/r/src", ompPid: 41 },
			{ tag: "b".repeat(32), cwd: "/elsewhere" },
		],
		hostedTabs: () => [{ tabId: "h1", pid: 41, label: "Fix the test (for host)" }],
		projects: () => ["/projects/plain"],
		spaceTargets: targets,
		appPid: () => 7,
		log,
		cleanupFacts: async () => ({ live: [], open: [], recent: [], pinned: [] }),
		removeWorkspace: vi.fn(),
		removalWork: vi.fn(),
		archiveHookRefusal: vi.fn(async () => null),
		ownedTags: () => ["c".repeat(32)],
		ompPidOf: tag => (tag === "a".repeat(32) ? 41 : undefined),
		sleepWorkspace: vi.fn(),
		liveTags: () => ["a".repeat(32)],
		autoCleanup: {
			report: vi.fn(),
			setRules: vi.fn(),
			setProject: vi.fn(),
			run: vi.fn(),
			previewSeen: vi.fn(),
		},
		call: async <T>(method: string, params: unknown) => (await call(method, params)) as T,
	});
	return { usage, log, targets };
}

describe("act: what a page may ask and whose processes End ends", () => {
	it("refuses every automatic cleanup change from a paired phone's page (row 19)", async () => {
		const { usage } = service(async () => ({ ended: [], left: [] }));
		for (const action of [
			{ kind: "cleanupRunNow" as const },
			{ kind: "cleanupPreviewSeen" as const, run: "p1" },
			{ kind: "cleanupProject" as const, repo: "/r", policy: null },
		]) {
			const result = await usage.act(action, { page: true });
			expect(result.kind, action.kind).toBe("failed");
		}
	});

	it("ends only this app's own tags, and keeps the host's own omp, not the page's (rows 21, 22)", async () => {
		const calls: Array<[string, unknown]> = [];
		const { usage } = service(async (method, params) => {
			calls.push([method, params]);
			return { ended: [], left: [] };
		});
		await usage.act({ kind: "endAll" });
		await usage.act({ kind: "endSession", tag: "a".repeat(32), picked: true, ompPid: 999 });
		expect(calls[0]).toEqual(["procs.endAll", { live: ["a".repeat(32)], owned: ["c".repeat(32)] }]);
		expect(calls[1]?.[1]).toMatchObject({ tag: "a".repeat(32), ompPid: 41 });
	});
});

describe("readResources", () => {
	it("answers each view of resources:read and reads an unknown one as the sessions", async () => {
		const reader = {
			use: vi.fn(async () => []),
			workspaces: vi.fn(async () => null),
			space: vi.fn(async (scan: boolean) => ({ snapshot: null, scanning: scan })),
			cleanup: vi.fn(async () => null),
		};
		await readResources(undefined, reader);
		await readResources("workspaces", reader);
		expect(await readResources({ space: true, scan: true }, reader)).toEqual({ snapshot: null, scanning: true });
		await readResources({ space: true }, reader);
		await readResources({ space: "yes" }, reader);
		expect(reader.use).toHaveBeenCalledTimes(2);
		expect(reader.workspaces).toHaveBeenCalledTimes(1);
		expect(reader.space.mock.calls).toEqual([[true], [false]]);
		expect(await readResources({ space: true }, undefined)).toEqual({ snapshot: null, scanning: false });
		expect(await readResources(undefined, undefined)).toBeNull();
	});

	it("answers one computer at a glance: this one from its own reading, a paired host through the link", async () => {
		const reader = {
			use: vi.fn(async () => []),
			workspaces: vi.fn(async (): Promise<ResourceUsage | null> => usage()),
			space: vi.fn(async (scan: boolean) => ({ snapshot: null, scanning: scan })),
			cleanup: vi.fn(async () => null),
		};
		const glance = {
			sampledAtMs: 7,
			cpuPercent: 4.5,
			momoBytes: 2 * GB,
			systemBytes: 16 * GB,
			availableBytes: 6 * GB,
			cpuCores: null,
			sessions: 1,
		};
		const host = vi.fn(async (_device: string, detail: boolean) => machineResources(usage(), detail));
		expect(await readResources({ machine: true }, reader, host)).toEqual(glance);
		expect(await readResources({ machine: true, detail: true }, reader, host)).toEqual({ ...glance, usage: usage() });
		expect(host).not.toHaveBeenCalled();
		expect(await readResources({ machine: true, device: "pc-b" }, reader, host)).toEqual(glance);
		await readResources({ machine: true, device: "pc-b", detail: true }, reader, host);
		expect(host.mock.calls).toEqual([
			["pc-b", false],
			["pc-b", true],
		]);
		expect(reader.workspaces).toHaveBeenCalledTimes(2);
		// No link to ask through, or a core that cannot read: no figures.
		expect(await readResources({ machine: true, device: "pc-b" }, reader)).toBeNull();
		reader.workspaces.mockResolvedValueOnce(null);
		expect(await readResources({ machine: true }, reader, host)).toBeNull();
	});

	it("takes a host's reply as sent, a backend this release does not know without its mark, and refuses another shape", () => {
		const whole = machineResources(usage(), true);
		expect(MachineResourcesSchema.parse(JSON.parse(JSON.stringify(whole)))).toEqual(whole);
		expect(whole).toEqual(hostReading);
		expect(MachineResourcesSchema.parse(null)).toBeNull();
		const newer = JSON.parse(JSON.stringify(whole));
		newer.usage.workspaces[0].sessions[0].backend = { kind: "from_a_newer_release" };
		expect(MachineResourcesSchema.parse(newer)?.usage?.workspaces[0].sessions[0].backend).toBeNull();
		expect(() => MachineResourcesSchema.parse({ ...whole, momoBytes: "2 GB" })).toThrow();
		expect(() => MachineResourcesSchema.parse({ snapshot: null, scanning: false })).toThrow();
	});
});

it("uses the pool for session rows and gives back only a quiet local tab", async () => {
	const id = hub().nextId();
	const read = vi.fn(() => [{ ompPid: 41 }, { ompPid: 42 }, {}]);
	const port = new CorePort({ read });
	const sleep = vi.fn(() => true);
	await core().call("ipc.start", { policy: IPC_POLICY });
	await core().call("procs.resourcesIpcPort", { port: port.id });
	hub().open(
		id,
		"pool",
		{},
		{
			item: () => {},
			lost: () => {},
			ask: (method, item) => {
				if (method === "sleep") return sleep();
				if (method === "facts") {
					return Object.fromEntries(
						(item.tabs as string[]).map(tab => [
							tab,
							{ sleep: true, processAlive: true, ...(tab === "shown" && { pid: 41 }) },
						]),
					);
				}
				throw new Error(`Unexpected pool request ${method}`);
			},
		},
	);
	try {
		const direct = { kind: "direct_api", provider: "anthropic" };
		hub().call(id, "seed", {
			tabs: [
				{ win: 1, tab: "shown", status: "ready", sessionFile: "/shown", full: [1] },
				{ win: 1, tab: "idle", status: "ready", sessionFile: "/idle", backend: direct },
				{ win: 1, tab: "remote", status: "ready", sessionFile: "/remote", device: "peer" },
			],
		});
		const invoke = async (channel: string, ...args: unknown[]) =>
			(
				await core().call<{ value: unknown }>("ipc.call", {
					caller: { key: "w1", window: 1 },
					dir: "invoke",
					channel,
					args,
				})
			).result.value;
		expect(await invoke("resources:read")).toEqual([
			{ ompPid: 41, tabId: "shown", quiet: false },
			{ ompPid: 42 },
			{},
		]);
		const footprint = await core().call<ResourceUsage>("procs.workspaceFootprints", {
			env: "MOMO_RESOURCE_USAGE_TEST_TAG",
			sessions: [{ tag: "a".repeat(32), cwd: "/work", ompPid: process.pid }],
			tabs: [{ tabId: "hosted", label: "Chat (for peer)", pid: process.pid }],
		});
		const sessions = footprint.result.workspaces.flatMap(workspace => workspace.sessions);
		expect(sessions).toHaveLength(2);
		expect(sessions).toEqual(
			expect.arrayContaining([
				expect.objectContaining({ tabId: "idle", backend: direct, quiet: true }),
				expect.objectContaining({ tabId: "hosted", label: "Chat (for peer)" }),
			]),
		);
		for (const tab of ["remote", "missing", "shown", null]) {
			expect(await invoke("resources:give-back", tab)).toBe("busy");
		}
		expect(sleep).not.toHaveBeenCalled();
		expect(await invoke("resources:give-back", "idle")).toBe("released");
		expect(sleep).toHaveBeenCalledOnce();
		expect(read).toHaveBeenCalledOnce();
	} finally {
		hub().close(id);
		port.close();
	}
});

describe("ResourceUsageService", () => {
	it("passes hosted labels, live tags, workspaces and the app's pid to the pool", async () => {
		const call = vi.fn(async (method: string) => (method === "disk.spaceSnapshot" ? snapshot(["/r", "/r-wt"]) : {}));
		const { usage } = service(call);
		await usage.space(false);
		await usage.workspaces();
		const [method, params] = call.mock.calls.at(-1) as unknown as [string, Record<string, unknown>];
		expect(method).toBe("procs.workspaceFootprints");
		expect(params.appPid).toBe(7);
		expect(params.tabs).toEqual([{ tabId: "h1", pid: 41, label: "Fix the test (for host)" }]);
		expect(params.sessions).toEqual([
			{ tag: "a".repeat(32), cwd: "/r/src", ompPid: 41 },
			{ tag: "b".repeat(32), cwd: "/elsewhere" },
		]);
		expect((params.workspaces as Array<{ path: string }>).map(w => w.path)).toEqual([
			"/r",
			"/r-wt",
			"/projects/plain",
		]);
	});

	it("sends only the host and confirmed PTY incarnation to the core and rejects page requests", async () => {
		const call = vi.fn(async () => null);
		const { usage } = service(call);
		const action = { kind: "closePty" as const, id: "terminal", incarnation: "first-run" };
		expect((await usage.act(action, { page: true })).kind).toBe("failed");
		expect(call).not.toHaveBeenCalled();
		expect((await usage.act(action)).kind).toBe("ptyClosed");
		expect(call).toHaveBeenCalledWith("procs.closePty", {
			host: "test-worker",
			id: "terminal",
			incarnation: "first-run",
		});
	});

	it("answers null when the core cannot read the processes", async () => {
		const { usage } = service(async () => {
			throw new Error("core gone");
		});
		expect(await usage.workspaces()).toBeNull();
	});

	it("reads the kept measurement once and runs one measurement at a time", async () => {
		const { promise: gate, resolve: open } = Promise.withResolvers<void>();
		const call = vi.fn(async (method: string) => {
			if (method === "disk.spaceSnapshot") return snapshot(["/old"]);
			await gate;
			return snapshot(["/r"]);
		});
		const { usage, targets } = service(call);
		const first = await usage.space(true);
		expect(first).toMatchObject({ scanning: true });
		expect(first.snapshot?.analysis.worktrees[0].path).toBe("/old");
		await usage.space(true);
		await usage.space(false);
		open();
		await usage.settled();
		expect(targets).toHaveBeenCalledTimes(1);
		expect(call.mock.calls.filter(([method]) => method === "disk.spaceScan")).toHaveLength(1);
		expect(call.mock.calls.filter(([method]) => method === "disk.spaceSnapshot")).toHaveLength(1);
		const scan = call.mock.calls.find(([method]) => method === "disk.spaceScan") as unknown as [
			string,
			Record<string, unknown>,
		];
		expect(scan[1].snapshot).toMatch(/[\\/]profile[\\/]disk-care[\\/]space\.json$/);
		expect(scan[1].history).toEqual({ ompSessions: "/agent/sessions" });
		const after = await usage.space(false);
		expect(after).toEqual({ snapshot: snapshot(["/r"]), scanning: false });
	});

	it("says why a measurement failed and keeps the last answer", async () => {
		const { usage, log } = service(async method => {
			if (method === "disk.spaceSnapshot") return snapshot(["/old"]);
			throw new Error("walk timed out");
		});
		await usage.space(true);
		await usage.settled();
		const state = await usage.space(false);
		expect(state.error).toBe("walk timed out");
		expect(state.snapshot?.analysis.worktrees[0].path).toBe("/old");
		expect(log).toHaveBeenCalledWith("space failed", { error: "walk timed out" });
	});
});
