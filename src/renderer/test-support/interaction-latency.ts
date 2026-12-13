import { expect } from "vitest";

/** Opt-in wall-clock checks on a quiet machine. Normal runs pin the work done and the ordering of IPC instead. */
export function reportLatency(name: string, samples: number[], budgetMs = 16): void {
	expect(samples.length).toBeGreaterThanOrEqual(100);
	const sorted = samples.toSorted((a, b) => a - b);
	const percentile = (p: number) => sorted[Math.ceil(sorted.length * p) - 1]!;
	const p95 = percentile(0.95);
	const p99 = percentile(0.99);
	console.info(`${name} (n=${samples.length}) p95=${p95.toFixed(3)}ms p99=${p99.toFixed(3)}ms`);
	expect.soft(p99, name).toBeLessThanOrEqual(budgetMs);
}

/**
 * Start just before dispatch. The Profiler callback runs after React commits DOM mutations.
 * The second timestamp includes the remaining effects flushed by act(). Neither measures paint.
 */
export function measureFirstCommit() {
	const commits: number[] = [];
	const settled: number[] = [];
	let start: number | undefined;
	let first: number | undefined;
	return {
		start() {
			first = undefined;
			start = performance.now();
		},
		onRender() {
			if (start !== undefined) first ??= performance.now();
		},
		stop() {
			const end = performance.now();
			if (start === undefined || first === undefined) throw new Error("Expected a React commit during interaction");
			commits.push(first - start);
			settled.push(end - start);
			start = undefined;
		},
		report(name: string) {
			reportLatency(`${name} including effects`, settled, 100);
			reportLatency(`${name} first commit`, commits);
		},
	};
}
