/**
 * The Resources popover's main side: a memory read names each live session with its tab's title and the workspaces
 * this computer knows; a disk measurement runs once at a time, the kept one is read from disk once, and a failed one
 * says why while the kept answer stays.
 */
import { describe, expect, it, vi } from "vitest";
import type { SpaceSnapshot } from "../shared/ipc-types";
import { ResourceUsageService, readResources } from "./resource-usage";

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
		userData: "/profile",
		ompSessions: () => "/agent/sessions",
		sessions: () => [
			{ tag: "a".repeat(32), cwd: "/r/src", ompPid: 41 },
			{ tag: "b".repeat(32), cwd: "/elsewhere" },
		],
		tabs: () => [{ tabId: "t1", pid: 41, label: "Fix the test" }],
		projects: () => ["/projects/plain"],
		spaceTargets: targets,
		appPid: () => 7,
		log,
		cleanupFacts: async () => ({ live: [], open: [], recent: [], pinned: [] }),
		removeWorkspace: vi.fn(),
		sleepWorkspace: vi.fn(),
		liveTags: () => [],
		call: async <T>(method: string, params: unknown) => (await call(method, params)) as T,
	});
	return { usage, log, targets };
}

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
});

describe("ResourceUsageService", () => {
	it("names live sessions by their tab and passes the known workspaces and the app's pid", async () => {
		const call = vi.fn(async (method: string) => (method === "disk.spaceSnapshot" ? snapshot(["/r", "/r-wt"]) : {}));
		const { usage } = service(call);
		await usage.space(false);
		await usage.workspaces();
		const [method, params] = call.mock.calls.at(-1) as unknown as [string, Record<string, unknown>];
		expect(method).toBe("procs.workspaceFootprints");
		expect(params.appPid).toBe(7);
		expect(params.sessions).toEqual([
			{ tag: "a".repeat(32), cwd: "/r/src", ompPid: 41, tabId: "t1", label: "Fix the test" },
			{ tag: "b".repeat(32), cwd: "/elsewhere" },
		]);
		expect((params.workspaces as Array<{ path: string }>).map(w => w.path)).toEqual([
			"/r",
			"/r-wt",
			"/projects/plain",
		]);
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
