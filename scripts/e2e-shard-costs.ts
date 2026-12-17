/**
 * Rewrites `scripts/e2e-shard-costs.json` from a full nightly's logs (`scripts/e2e-shard.ts` deals the shards by it):
 *
 *   bun scripts/e2e-shard-costs.ts <run-id>
 *
 * Sums test times per --test-list selector. Includes failed tests and records files that only skipped at zero seconds.
 * A selector the run did not reach keeps its previous cost while the file still exists.
 *
 * Rewrites `scripts/windows-release-costs.json`, which deals the release's Windows @smoke shards, from the reports
 * those shards upload (`windows-report-<n>.json`, kept 7 days), averaged over the given release runs:
 *
 *   bun scripts/e2e-shard-costs.ts --release <run-id> [<run-id>…]
 */

import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { shardSelector } from "./e2e-shard";
import { gh as ghRun } from "./gh-run";

const FILE = path.join(import.meta.dirname, "e2e-shard-costs.json");
const RELEASE_FILE = path.join(import.meta.dirname, "windows-release-costs.json");
const UNIT_SECONDS: Readonly<Record<string, number>> = { ms: 0.001, s: 1, m: 60 };

/**
 * Each spec file's summed test seconds in a shard's log, whose list reporter prints one line per test that ran:
 * `  ✓  12 e2e/smoke.e2e.ts:59:1 › title (13.4s)`, a failed one with `✘`, with colour codes between the parts. On a
 * Windows runner (the suite's only one) the reporter writes `ok` and `x` for the marks and `e2e\smoke.e2e.ts` for the
 * path.
 */
export function parseSpecSeconds(log: string): Map<string, number> {
	const seconds = new Map<string, number>();
	// gh prints the escape character of a colour code either raw or as the two characters `^[`.
	const plain = log.replace(/(?:\x1b|\^\[)\[[0-9;]*m/g, "");
	for (const match of plain.matchAll(/(✓|✘|\bok\b|\bx\b|-)\s+\d+ e2e[\\/](\S+\.e2e\.ts):\d+:\d+ › (.+)$/gm)) {
		const [, mark, path, summary] = match;
		if (!path || !summary) continue;
		const duration = mark === "-" ? null : / \((\d+(?:\.\d+)?)(ms|s|m)\)\s*$/.exec(summary);
		if (mark !== "-" && !duration) throw new Error(`Missing test duration: ${summary}`);
		const title = summary.slice(0, duration?.index ?? summary.length).trimEnd();
		const key = shardSelector(path.replaceAll("\\", "/"), title.split(" › ", 1)[0] ?? title);
		const elapsed = duration ? Number(duration[1]) * (UNIT_SECONDS[duration[2] ?? "s"] ?? 1) : 0;
		seconds.set(key, (seconds.get(key) ?? 0) + elapsed);
	}
	return seconds;
}

/** What `scripts/windows-release-reporter.mjs` writes of each case into a shard's `windows-report-<n>.json`. */
export interface ReleaseReport {
	cases: ReadonlyArray<{ name: string; test: { results: ReadonlyArray<{ duration: number }> } }>;
}

/**
 * Each spec file's test seconds in a release, the sum over every shard's report (`runs[i]` holds run i's reports),
 * averaged over the runs that ran the file. A file whose cases all skipped counts zero seconds.
 */
export function releaseSpecSeconds(runs: ReadonlyArray<ReadonlyArray<ReleaseReport>>): Map<string, number> {
	const measured = new Map<string, number[]>();
	for (const reports of runs) {
		const run = new Map<string, number>();
		for (const { cases } of reports)
			for (const { name, test } of cases) {
				const file = (name.split(" › ", 1)[0] ?? name).replace(/^e2e\//, "");
				const ms = test.results.reduce((sum, result) => sum + result.duration, 0);
				run.set(file, (run.get(file) ?? 0) + ms / 1000);
			}
		for (const [file, seconds] of run) measured.set(file, [...(measured.get(file) ?? []), seconds]);
	}
	return new Map(
		[...measured].map(([file, seconds]) => [file, seconds.reduce((sum, each) => sum + each, 0) / seconds.length]),
	);
}

function writeCosts(file: string, costs: ReadonlyMap<string, number>): void {
	writeFileSync(
		file,
		`${JSON.stringify(Object.fromEntries([...costs].sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1))), null, "\t")}\n`,
	);
}

if (import.meta.main) {
	const release = process.argv[2] === "--release";
	const runs = process.argv.slice(release ? 3 : 2, release ? undefined : 3);
	if (runs.length === 0 || !runs.every(run => /^\d+$/.test(run))) {
		console.error(
			"usage: bun scripts/e2e-shard-costs.ts <run-id>\n       bun scripts/e2e-shard-costs.ts --release <run-id>...",
		);
		process.exit(2);
	}
	const gh = (...args: string[]) => {
		const result = ghRun(args, { maxBuffer: 512 << 20 });
		if (!result.ok) throw new Error(`gh ${args.join(" ")} failed: ${result.err}`);
		return result.out;
	};
	if (release) {
		const reports = runs.map(run => {
			const dir = mkdtempSync(path.join(tmpdir(), `windows-reports-${run}-`));
			try {
				gh("run", "download", run, "--pattern", "windows-report-*", "--dir", dir);
				const files = readdirSync(dir, { recursive: true, encoding: "utf8" }).filter(name =>
					/windows-report-\d+\.json$/.test(name),
				);
				console.log(`[e2e-shard-costs] release run ${run}: ${files.length} shard reports`);
				return files.map(name => JSON.parse(readFileSync(path.join(dir, name), "utf8")) as ReleaseReport);
			} finally {
				rmSync(dir, { recursive: true, force: true });
			}
		});
		const costs = new Map([...releaseSpecSeconds(reports)].map(([file, seconds]) => [file, Math.round(seconds)]));
		writeCosts(RELEASE_FILE, costs);
		console.log(`[e2e-shard-costs] ${costs.size} release spec files`);
		process.exit(0);
	}
	const [run = ""] = runs;
	const jobs: Array<{ name: string; databaseId: number }> = JSON.parse(gh("run", "view", run, "--json", "jobs")).jobs;
	const measured = new Map<string, number>();
	for (const job of jobs.filter(entry => /\be2e \(shard /.test(entry.name))) {
		const found = parseSpecSeconds(gh("run", "view", run, "--job", String(job.databaseId), "--log"));
		console.log(`[e2e-shard-costs] ${job.name}: ${found.size} selectors`);
		for (const [file, seconds] of found) measured.set(file, (measured.get(file) ?? 0) + seconds);
	}
	if (measured.size === 0) {
		console.error(`[e2e-shard-costs] run ${run} has no e2e shard job with test lines`);
		process.exit(1);
	}
	const kept: Record<string, number> = JSON.parse(readFileSync(FILE, "utf8"));
	const costs = new Map(
		Object.entries(kept).filter(([key]) => existsSync(path.join("e2e", key.split(" › ")[0] ?? key))),
	);
	for (const [key, seconds] of measured) costs.set(key, Math.round(seconds));
	writeCosts(FILE, costs);
	console.log(`[e2e-shard-costs] ${costs.size} selectors`);
}
