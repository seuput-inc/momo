/**
 * Rewrites `scripts/vitest-shard-costs.json` from a CI run's logs:
 *
 *   bun scripts/vitest-shard-costs.ts <run-id>
 *
 * Collects Linux renderer and tooling, Windows platform and macOS native tests from a successful run.
 * Keeps costs for projects the run did not exercise, and drops measured files below MIN_SECONDS.
 */

import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { gh as ghRun } from "./gh-run";

/** Shorter files are most of the count and little of the time; the sequencer gives them one flat cost. */
const MIN_SECONDS = 2;
const FILE = path.join(import.meta.dirname, "vitest-shard-costs.json");

/**
 * Each test file's seconds in a vitest job's log, whose default reporter prints one line per file:
 * ` ✓  node  src/main/a.test.ts (86 tests | 1 skipped) 4789ms`, with colour codes between the parts.
 */
export function parseDurations(log: string): Map<string, number> {
	const seconds = new Map<string, number>();
	// gh prints the escape character of a colour code either raw or as the two characters `^[`.
	const plain = log.replace(/(?:\x1b|\^\[)\[[0-9;]*m/g, "");
	for (const match of plain.matchAll(
		/[✓❯×]\s+(?:\S+\s+)?(\S+\.(?:test|spec)\.[cm]?[jt]sx?)\s+\([^)]*\)\s+(\d+)\s*ms/g,
	)) {
		const file = (match[1] ?? "").replaceAll("\\", "/");
		seconds.set(file, Math.max(seconds.get(file) ?? 0, Number(match[2]) / 1000));
	}
	return seconds;
}

/** gh run view --log prefixes each line with the job's display name and a tab. */
export function measuredCosts(log: string, previous: Record<string, Record<string, number>>) {
	const costs = { ...previous };
	const lines = log.split("\n").filter(line => line.includes("ms") && /[✓❯×]/.test(line));
	for (const [platform, pattern] of [
		["linux", /^(?:check \(|tooling \/ (?:shard|stock) \d+\/\d+\t)/],
		["win32", /^win-platform \(/],
		["darwin", /^(?:mac \/ )?mac-native(?:\s+\(|\t)/],
	] as const) {
		const measured = parseDurations(lines.filter(line => pattern.test(line)).join("\n"));
		if (!measured.size) continue;
		const updated = new Map(Object.entries(previous[platform] ?? {}));
		for (const [file, seconds] of measured) {
			if (seconds < MIN_SECONDS) updated.delete(file);
			else updated.set(file, Math.round(seconds * 10) / 10);
		}
		costs[platform] = Object.fromEntries([...updated].sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1)));
	}
	return costs;
}

if (import.meta.main) {
	const run = process.argv[2] ?? "";
	if (!/^\d+$/.test(run)) {
		console.error("usage: bun scripts/vitest-shard-costs.ts <run-id>");
		process.exit(2);
	}
	const gh = (...args: string[]) => {
		const result = ghRun(args, { maxBuffer: 512 << 20 });
		if (!result.ok) throw new Error(`gh ${args.join(" ")} failed: ${result.err}`);
		return result.out;
	};
	const conclusion = gh("run", "view", run, "--json", "conclusion", "--jq", ".conclusion").trim();
	if (conclusion !== "success") throw new Error(`Run ${run} did not succeed. Costs kept.`);
	const costs = measuredCosts(gh("run", "view", run, "--log"), JSON.parse(readFileSync(FILE, "utf8")));
	writeFileSync(FILE, `${JSON.stringify(costs, null, "\t")}\n`);
}
