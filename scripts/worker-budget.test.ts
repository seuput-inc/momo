import { expect, it, vi } from "vitest";
import { macAvailableBytes, workerBudget } from "./worker-budget";

const total = 24 * 1024 ** 3;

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
