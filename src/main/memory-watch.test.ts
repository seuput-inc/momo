import { afterEach, expect, it, vi } from "vitest";
import { readWatchMemory } from "./idle-release";
import {
	hibernateConfigure,
	hibernateEvaluate,
	hibernateMark,
	type MemoryReading,
	watchProcesses,
} from "./memory-sampler";
import { SAMPLE_MS, startMemoryWatch } from "./memory-watch";

// The record is the core's (`procs.pressureRecord`); this test only needs it to read the tabs and answer.
vi.mock("./memory-record", async importOriginal => ({
	...(await importOriginal<typeof import("./memory-record")>()),
	memoryRecord: vi.fn(async (snapshot: () => unknown) => {
		snapshot();
		return { top: [], sessions: [], sessionsMb: 0, momoMb: 0, otherMb: 0 };
	}),
}));

vi.mock("./idle-release", () => ({ readWatchMemory: vi.fn() }));

vi.mock("./memory-sampler", () => ({
	watchProcesses: vi.fn(),
	hibernateConfigure: vi.fn(),
	hibernateEvaluate: vi.fn(),
	hibernateMark: vi.fn(),
}));

afterEach(() => {
	vi.clearAllTimers();
	vi.useRealTimers();
	vi.resetAllMocks();
});

it("evaluates the tabs after the pressure record and skips evaluation on a failed listing", async () => {
	vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
	vi.setSystemTime(0);
	const GiB = 1024 ** 3;
	const real: MemoryReading = { totalBytes: 16 * GiB, availableBytes: 8 * GiB, pressure: "normal" };
	const rows = [{ pid: 17, ppid: 1, bytes: 2 * GiB }];
	const snapshot = { rows, busyParents: [1], quietTrees: [] };
	vi.mocked(readWatchMemory).mockResolvedValue({ real, memoryShort: true });
	vi.mocked(watchProcesses).mockResolvedValueOnce(snapshot).mockResolvedValueOnce(null).mockResolvedValue(snapshot);
	const oldTab = { tabId: "old", label: "closed", pid: 16, quiet: true };
	const newTab = { tabId: "new", label: "new tab", pid: 17, quiet: true };
	let current = oldTab;
	const tabs = vi.fn(() => [current]);
	const log = vi.fn((message: string, _details: Record<string, unknown>) => {
		if (message === "memory short") current = newTab;
	});
	vi.mocked(hibernateEvaluate)
		.mockResolvedValueOnce(null)
		.mockResolvedValueOnce(null)
		.mockResolvedValue({
			memoryShort: true,
			pressure: "normal",
			residentCount: 1,
			evaluations: [],
			evict: [
				{ tabId: "new", label: "new tab", pid: 17, bytes: 2 * GiB, quietMs: SAMPLE_MS, reason: "memoryPressure" },
			],
		});
	const firstSample = Promise.withResolvers<void>();
	const sampled = vi.fn(() => firstSample.resolve());
	const release = vi.fn(() => true);
	startMemoryWatch({
		tabs,
		log,
		sampled,
		release,
		owners: () => [],
		testReading: () => ({ ...real, availableBytes: GiB }),
		releaseQuietMs: 0,
	});
	await firstSample.promise;
	expect(sampled).toHaveBeenLastCalledWith(real, rows, [newTab], 0);
	expect(readWatchMemory).toHaveBeenCalledWith({ ...real, availableBytes: GiB });
	expect(release).not.toHaveBeenCalled();
	const reads = tabs.mock.calls.length;
	await vi.advanceTimersByTimeAsync(SAMPLE_MS);
	expect(tabs).toHaveBeenCalledTimes(reads);
	expect(sampled).toHaveBeenLastCalledWith(real, null, [], SAMPLE_MS);
	expect(release).not.toHaveBeenCalled();
	await vi.advanceTimersByTimeAsync(SAMPLE_MS);
	expect(hibernateEvaluate).toHaveBeenCalledTimes(2);
	expect(hibernateEvaluate).toHaveBeenLastCalledWith({
		tabs: [newTab],
		nowMs: 2 * SAMPLE_MS,
		reading: { ...real, availableBytes: GiB },
		watchProcesses: snapshot,
	});
	expect(release).not.toHaveBeenCalled();
	await vi.advanceTimersByTimeAsync(SAMPLE_MS);
	expect(release.mock.calls).toEqual([["new"]]);
	expect(log).toHaveBeenCalledWith("memory release", {
		tab: "new",
		label: "new tab",
		reason: "memoryPressure",
		gb: 2,
		availableGb: 1,
		pressure: "normal",
	});
});

it("marks only the tabs that confirmed hibernation after the core picked them", async () => {
	vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
	vi.setSystemTime(10_000);
	const GiB = 1024 ** 3;
	const reading: MemoryReading = { totalBytes: 16 * GiB, availableBytes: GiB, pressure: "critical" };
	const rows = [
		{ pid: 101, ppid: 1, bytes: 3 * GiB },
		{ pid: 102, ppid: 1, bytes: 2 * GiB },
	];
	const snapshot = { rows, busyParents: [1], quietTrees: [] };
	vi.mocked(readWatchMemory).mockResolvedValue({ real: reading, memoryShort: true });
	vi.mocked(watchProcesses).mockResolvedValue(snapshot);
	vi.mocked(hibernateConfigure).mockResolvedValue(null);
	vi.mocked(hibernateEvaluate).mockResolvedValue({
		memoryShort: true,
		pressure: "critical",
		residentCount: 2,
		evict: [
			{
				tabId: "tab-a",
				pid: 101,
				label: "heavy tab",
				sessionPath: "/sessions/a.jsonl",
				cwd: "/work/a",
				bytes: 3 * GiB,
				quietMs: 90_000,
				reason: "criticalPressure",
			},
			{
				tabId: "tab-b",
				pid: 102,
				label: "idle tab",
				bytes: 2 * GiB,
				quietMs: 120_000,
				reason: "proactiveIdle",
			},
		],
		evaluations: [],
	});
	vi.mocked(hibernateMark).mockResolvedValue({});

	const log = vi.fn();
	const release = vi.fn();
	const done = Promise.withResolvers<void>();
	const wrappedRelease = (tabId: string) => {
		release(tabId);
		if (release.mock.calls.length === 2) done.resolve();
		return tabId === "tab-a";
	};
	startMemoryWatch({
		tabs: () => [
			{
				tabId: "tab-a",
				pid: 101,
				label: "heavy tab",
				quiet: true,
				sessionPath: "/sessions/a.jsonl",
				cwd: "/work/a",
			},
			{ tabId: "tab-b", pid: 102, label: "idle tab", quiet: true },
		],
		log,
		release: wrappedRelease,
		releaseQuietMs: 30_000,
	});
	await done.promise;

	expect(hibernateConfigure).toHaveBeenCalledWith({ pressureQuietMs: 30_000 });
	expect(hibernateEvaluate).toHaveBeenCalledWith({
		tabs: [
			{
				tabId: "tab-a",
				pid: 101,
				label: "heavy tab",
				quiet: true,
				sessionPath: "/sessions/a.jsonl",
				cwd: "/work/a",
			},
			{ tabId: "tab-b", pid: 102, label: "idle tab", quiet: true },
		],
		nowMs: 10_000,
		reading,
		watchProcesses: snapshot,
	});
	expect(release.mock.calls).toEqual([["tab-a"], ["tab-b"]]);
	expect(log).toHaveBeenCalledWith("memory release", {
		tab: "tab-a",
		label: "heavy tab",
		gb: 3,
		reason: "criticalPressure",
		availableGb: 1,
		pressure: "critical",
	});
	expect(hibernateMark).toHaveBeenCalledWith({
		action: "hibernated",
		tabId: "tab-a",
		label: "heavy tab",
		sessionPath: "/sessions/a.jsonl",
		cwd: "/work/a",
		freedBytes: 3 * GiB,
		reason: "criticalPressure",
	});
	expect(hibernateMark).toHaveBeenCalledTimes(1);
});

it("sends the person's idle stop window with the pressure window, null for Never, and again when it changes", async () => {
	vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
	vi.setSystemTime(0);
	const GiB = 1024 ** 3;
	const reading: MemoryReading = { totalBytes: 16 * GiB, availableBytes: 8 * GiB, pressure: "normal" };
	vi.mocked(readWatchMemory).mockResolvedValue({ real: reading, memoryShort: false });
	vi.mocked(watchProcesses).mockResolvedValue({ rows: [], busyParents: [1], quietTrees: [] });
	vi.mocked(hibernateConfigure).mockImplementation(async policy => ({
		proactiveQuietMs: policy.proactiveQuietMs ?? null,
		pressureQuietMs: policy.pressureQuietMs ?? 0,
		criticalQuietMs: 0,
		reserveFraction: 0.15,
		maxResidentTabs: 6,
		capQuietMs: 0,
		maxEvictionsNormal: 1,
		maxEvictionsCritical: 3,
		cooldownMs: 0,
	}));
	const evaluated = Promise.withResolvers<void>();
	vi.mocked(hibernateEvaluate).mockImplementation(async () => {
		evaluated.resolve();
		return { memoryShort: false, residentCount: 0, evict: [], evaluations: [] };
	});
	let proactive: number | null = 30 * 60_000;
	const watch = startMemoryWatch({
		tabs: () => [],
		log: vi.fn(),
		release: vi.fn(),
		releaseQuietMs: 30_000,
		proactiveQuietMs: () => proactive,
	});
	await evaluated.promise;
	expect(vi.mocked(hibernateConfigure).mock.calls).toEqual([
		[{ pressureQuietMs: 30_000, proactiveQuietMs: 30 * 60_000 }],
	]);
	// Configured once: the next sample does not send it again.
	await vi.advanceTimersByTimeAsync(SAMPLE_MS);
	expect(hibernateConfigure).toHaveBeenCalledTimes(1);
	// Never: proactive stop off, sent at once (not at the next sample), the pressure window kept.
	proactive = null;
	watch.policyChanged();
	await vi.waitFor(() => expect(hibernateConfigure).toHaveBeenCalledTimes(2));
	expect(hibernateConfigure).toHaveBeenLastCalledWith({ pressureQuietMs: 30_000, proactiveQuietMs: null });
	await vi.advanceTimersByTimeAsync(SAMPLE_MS);
	expect(hibernateConfigure).toHaveBeenCalledTimes(2);
});

it("asks the core again at the next sample when it did not take the policy", async () => {
	vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
	vi.setSystemTime(0);
	const GiB = 1024 ** 3;
	vi.mocked(readWatchMemory).mockResolvedValue({
		real: { totalBytes: 16 * GiB, availableBytes: 8 * GiB, pressure: "normal" },
		memoryShort: false,
	});
	vi.mocked(watchProcesses).mockResolvedValue({ rows: [], busyParents: [1], quietTrees: [] });
	vi.mocked(hibernateConfigure).mockResolvedValue(null);
	const evaluated = Promise.withResolvers<void>();
	vi.mocked(hibernateEvaluate).mockImplementation(async () => {
		evaluated.resolve();
		return { memoryShort: false, residentCount: 0, evict: [], evaluations: [] };
	});
	startMemoryWatch({ tabs: () => [], log: vi.fn(), release: vi.fn(), proactiveQuietMs: () => 15 * 60_000 });
	await evaluated.promise;
	expect(hibernateConfigure).toHaveBeenCalledTimes(1);
	expect(hibernateConfigure).toHaveBeenLastCalledWith({ proactiveQuietMs: 15 * 60_000 });
	await vi.advanceTimersByTimeAsync(SAMPLE_MS);
	expect(hibernateConfigure).toHaveBeenCalledTimes(2);
});
