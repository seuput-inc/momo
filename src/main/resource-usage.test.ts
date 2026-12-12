/**
 * The Resources popover: a memory read names each live session with its tab's title and the workspaces
 * this computer knows; a disk measurement runs once at a time, the kept one is read from disk once, and a failed one
 * says why while the kept answer stays.
 */
import { promises as fs } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import hostReading from "../../native/momo/crates/agent/src/procs/host-reading.json";
import type { CleanupScan, ResourceUsage, SpaceSnapshot, SpaceState } from "../shared/ipc-types";
import { machineResources } from "../shared/machine-resources";
import { hub } from "./core/hub";
import { CorePort } from "./core/ports";
import { core } from "./core/process";
import { MachineResourcesSchema } from "./remote/app-protocol";
import { ResourceUsageService } from "./resource-usage";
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

function service() {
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
		archiveHookRefusal: vi.fn(async () => null),
		ownedTags: () => ["c".repeat(32)],
		autoCleanup: {
			reportFacts: vi.fn(),
			settingsChanged: vi.fn(),
			run: vi.fn(),
		},
	});
	return { usage, log, targets };
}

describe("Resources IPC", () => {
	it("routes disk reads, drops untrusted fields and refuses paired cleanup and close requests before asking main", async () => {
		const userData = await fs.mkdtemp(join(tmpdir(), "resources-"));
		const workspaceFacts = { profile: userData, sessions: [], owned: [] };
		const targets = vi.fn(() => ({ worktrees: [{ id: "/r", path: "/r", main: true }] }));
		const cleanupContext = vi.fn(() => ({ live: [], pinned: [], recent: [], open: [] }));
		const cleanupRuntime = () => ({
			file: join(userData, "disk-care", "cleanup.json"),
			running: false,
			automatic: true,
			nextRunAt: 12000,
			knownProjects: [],
		});
		const cleanupNow = vi.fn(() => null);
		const settingsChanged = vi.fn();
		const port = new CorePort({ targets, cleanupContext, cleanupNow, cleanupRuntime, settingsChanged });
		await core().call("ipc.start", { policy: IPC_POLICY, userData });
		core().push("procs.owners", workspaceFacts);
		await core().call("disk.carePort", { port: port.id, state: {}, now: Date.now() });
		try {
			const invoke = async (channel: string, value: unknown, page = false) =>
				(
					await core().call<{ value: unknown }>("ipc.call", {
						caller: page ? { key: "paired", window: -1, connId: "phone" } : { key: "w1", window: 1 },
						dir: "invoke",
						channel,
						args: [value],
					})
				).result.value;
			expect(await invoke("resources:read", { space: true })).toEqual({ snapshot: null, scanning: false });
			expect(await invoke("resources:read", { space: "yes" })).toEqual([]);
			expect(await invoke("resources:read", { autoCleanup: true })).toMatchObject({
				runs: [],
				previewSeen: false,
				nextRunAt: 12000,
			});
			const scan = (await invoke("resources:read", {
				cleanup: true,
				visible: [1, "/r"],
				dirtyEditors: false,
				pinned: ["/r"],
			})) as CleanupScan;
			expect(scan.candidates[0].blockers).toContain("active-workspace");
			expect(scan.candidates[0].blockers).not.toContain("pinned");
			expect(scan.candidates[0].blockers).not.toContain("dirty-editor-buffer");
			for (const kind of ["cleanupRunNow", "cleanupPreviewSeen", "cleanupProject", "cleanupRules", "closePty"]) {
				expect(await invoke("resources:act", { kind }, true)).toMatchObject({
					kind: "failed",
					message: expect.stringContaining("computer"),
				});
			}
			expect(
				await invoke("resources:act", { kind: "closePty", host: "foreign", id: "missing", incarnation: "old" }),
			).toEqual({
				kind: "failed",
				message: "Terminal ended or restarted",
			});
			expect(cleanupNow).not.toHaveBeenCalled();
			expect(settingsChanged).not.toHaveBeenCalled();
			expect(await invoke("resources:act", { kind: "cleanupRunNow" })).toMatchObject({ kind: "autoCleanup" });
			expect(cleanupNow).toHaveBeenCalledOnce();
			expect(
				await invoke("resources:act", {
					kind: "cleanupProject",
					repo: "/r",
					policy: { mode: "off" },
					file: "/outside",
				}),
			).toMatchObject({ kind: "autoCleanup", report: { projects: { "/r": { mode: "off" } } } });
			expect(settingsChanged).toHaveBeenCalledOnce();
		} finally {
			core().push("procs.owners", null);
			port.close();
			await fs.rm(userData, { recursive: true, force: true });
		}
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
	const userData = await fs.mkdtemp(join(tmpdir(), "resources-pool-"));
	const targets = vi.fn(() => ({ worktrees: [{ id: "/work", path: "/work", main: true }] }));
	const workspaceFacts = {
		env: "MOMO_RESOURCE_USAGE_TEST_TAG",
		owned: ["a".repeat(32)],
		profile: userData,
		projects: ["/work"],
		sessions: [{ tag: "a".repeat(32), cwd: "/work", ompPid: process.pid }],
		tabs: [{ tabId: "hosted", label: "Chat (for peer)", pid: process.pid }],
	};
	const port = new CorePort({ targets });
	const sleep = vi.fn(() => true);
	await core().call("ipc.start", { policy: IPC_POLICY, userData });
	core().push("procs.owners", workspaceFacts);
	await core().call("disk.carePort", { port: port.id, state: {}, now: Date.now() });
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
							{
								cwd: tab === "idle" ? "/other" : "/work/app",
								sleep: true,
								processAlive: true,
								...(tab === "shown" && { pid: 41 }),
							},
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
		expect(await invoke("resources:read", { machine: true, device: "unknown" })).toBeNull();
		expect(targets).not.toHaveBeenCalled();
		const machine = (await invoke("resources:read", { machine: true, detail: true })) as { usage: ResourceUsage };
		expect(machine).toEqual(machineResources(machine.usage, true));
		const footprint = (await invoke("resources:read", "workspaces")) as ResourceUsage;
		const sessions = footprint.workspaces.flatMap(workspace => workspace.sessions);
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
		// The native workspace request uses the local pool. It omits the remote
		// tab even when its folder looks local, and keeps the visible one.
		expect(await invoke("resources:act", { kind: "sleep", path: "/work" })).toMatchObject({
			kind: "slept",
			slept: [],
			kept: [{ tabId: "shown" }],
		});
		expect(sleep).not.toHaveBeenCalled();
		expect(await invoke("resources:give-back", "idle")).toBe("released");
		expect(sleep).toHaveBeenCalledOnce();
		expect(targets).toHaveBeenCalledOnce();
	} finally {
		hub().close(id);
		core().push("procs.owners", null);
		port.close();
		await fs.rm(userData, { recursive: true, force: true });
	}
});

describe("ResourceUsageService", () => {
	it("returns live owners and hosted labels synchronously without discovering worktrees", async () => {
		const { usage, targets } = service();
		const facts = usage.workspaceFacts();
		expect(facts.appPid).toBe(7);
		expect(facts.tabs).toEqual([{ tabId: "h1", pid: 41, label: "Fix the test (for host)" }]);
		expect(facts.sessions).toEqual([
			{ tag: "a".repeat(32), cwd: "/r/src", ompPid: 41 },
			{ tag: "b".repeat(32), cwd: "/elsewhere" },
		]);
		expect(facts.owned).toEqual(["c".repeat(32)]);
		expect(targets).not.toHaveBeenCalled();
		expect(await usage.targets()).toMatchObject({
			worktrees: [{ path: "/r" }],
			history: { ompSessions: "/agent/sessions" },
		});
	});

	it("keeps the last good snapshot during a shared scan and after a failure", async () => {
		const userData = await fs.mkdtemp(join(tmpdir(), "resource-storage-"));
		const file = join(userData, "disk-care", "space.json");
		const worktree = join(userData, "work");
		await fs.mkdir(join(userData, "disk-care"));
		await fs.mkdir(worktree);
		await fs.writeFile(join(worktree, "file"), "hello");
		await fs.writeFile(file, JSON.stringify(snapshot(["/old"])));
		const { promise: gate, resolve: open } = Promise.withResolvers<void>();
		let fail = false;
		const targets = vi.fn(async () => {
			await gate;
			if (fail) throw new Error("walk timed out");
			return {
				worktrees: [{ id: worktree, path: worktree, main: true }],
				history: { home: userData, journals: join(userData, "journals"), ompSessions: join(userData, "sessions") },
			};
		});
		const port = new CorePort({ targets });
		const read = async (scan = false) =>
			(
				await core().call<{ value: SpaceState }>("ipc.call", {
					caller: { key: "w1", window: 1 },
					dir: "invoke",
					channel: "resources:read",
					args: [{ space: true, scan }],
				})
			).result.value;
		try {
			await core().call("ipc.start", { policy: IPC_POLICY, userData });
			await core().call("disk.carePort", { port: port.id, state: {}, now: Date.now() });
			const first = await read(true);
			expect(first.scanning).toBe(true);
			expect(first.snapshot?.analysis.worktrees[0].path).toBe("/old");
			await fs.rm(file);
			expect(await read(true)).toEqual(first);
			expect(await read()).toEqual(first);
			open();
			await vi.waitFor(async () => expect((await read()).scanning).toBe(false));
			expect(targets).toHaveBeenCalledTimes(1);
			const after = await read();
			expect(after.snapshot?.analysis.worktrees[0].path).toBe(worktree);
			expect(JSON.parse(await fs.readFile(file, "utf8"))).toEqual(after.snapshot);
			const sizes = await core().call<[string, number][]>("procs.measuredSizes", { profile: userData });
			expect(sizes.result).toEqual([[worktree, after.snapshot?.analysis.worktrees[0].sizeBytes]]);
			fail = true;
			expect((await read(true)).scanning).toBe(true);
			await vi.waitFor(async () => expect((await read()).scanning).toBe(false));
			expect(await read()).toEqual({ ...after, error: "walk timed out" });
		} finally {
			open();
			port.close();
			await fs.rm(userData, { recursive: true, force: true });
		}
	});
});
