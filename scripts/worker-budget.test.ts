import { expect, it, vi } from "vitest";
import { macAvailableBytes, rendererBuildEnv, workerBudget } from "./worker-budget";

const total = 24 * 1024 ** 3;

it("waits for renderer headroom and resizes only the admitted child, including on a 7 GiB host", async () => {
	const options = "--use-system-ca --max-old-space-size=1024";
	const worker = { NODE_OPTIONS: options, MOMO_NODE_HEAP_MB: "1024" };
	const free = vi.fn().mockReturnValueOnce(3072).mockReturnValueOnce(5119).mockReturnValue(5120);
	const pause = vi.fn(async () => {});
	const child = await rendererBuildEnv(worker, free, pause);
	expect(pause).toHaveBeenCalledTimes(2);
	expect(child.NODE_OPTIONS).toBe("--use-system-ca --max-old-space-size=3072");
	expect(worker.NODE_OPTIONS).toBe(options);
	expect((await rendererBuildEnv(worker, () => 7168)).NODE_OPTIONS).toContain("=3584");
	expect((await rendererBuildEnv(worker, () => 32768)).NODE_OPTIONS).toContain("=4096");
});

it("leaves user limits, changed options and CI untouched even at the worker default", async () => {
	const worker = { NODE_OPTIONS: "--max-old-space-size=1024", MOMO_NODE_HEAP_MB: "1024" };
	const sample = vi.fn();
	for (const env of [
		{ NODE_OPTIONS: worker.NODE_OPTIONS },
		{ ...worker, GITHUB_ACTIONS: "true" },
		{ ...worker, NODE_OPTIONS: "--max_old_space_size=512" },
		{ ...worker, NODE_OPTIONS: "--max-old-space-size=512 --max-old-space-size=1024" },
	]) {
		expect(await rendererBuildEnv(env, sample)).toBe(env);
	}
	expect(sample).not.toHaveBeenCalled();
});

it("stops before starting Vite if the renderer cannot fit", async () => {
	const worker = { NODE_OPTIONS: "--max-old-space-size=1024", MOMO_NODE_HEAP_MB: "1024" };
	vi.useFakeTimers();
	try {
		const result = expect(
			rendererBuildEnv(
				worker,
				() => 2000,
				async () => {
					vi.advanceTimersByTime(120_000);
				},
			),
		).rejects.toThrow("2000 MiB available");
		await result;
	} finally {
		vi.useRealTimers();
	}
});

it("uses Darwin's available percentage even when unallocated pages are scarce", () => {
	const query = vi.fn(() => "39\n");
	const available = macAvailableBytes(total, query);
	expect(available).toBe((total * 39) / 100);
	expect(workerBudget(15, available, total)).toBe(2);
	expect(query.mock.calls).toEqual([["/usr/sbin/sysctl", ["-n", "kern.memorystatus_level"]]]);
});

it("falls back to reclaimable vm_stat pages using the reported page size", () => {
	const stats = `Mach Virtual Memory Statistics: (page size of 16384 bytes)
Pages free:        7729.
Pages inactive:    420000.
Pages speculative: 17300.
Pages purgeable:   13021.
Pages active:      100000.`;
	const query = (command: string) => (command === "/usr/bin/vm_stat" ? stats : "");
	const available = macAvailableBytes(total, query);
	expect(available).toBe((7729 + 420000 + 17300 + 13021) * 16384);
	expect(workerBudget(15, available, total)).toBeGreaterThan(1);
	expect(macAvailableBytes(total, () => "")).toBeUndefined();
	expect(macAvailableBytes(total, () => "0")).toBe(0);
});
