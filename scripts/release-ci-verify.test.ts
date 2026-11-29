import fs from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { parse } from "yaml";
import {
	DISALLOWED_JOB_CONCLUSIONS,
	REQUIRED_CI_JOBS,
	selectCandidateRuns,
	verifyCiForSha,
	verifyRunJobs,
} from "./release-ci-verify.mjs";

const ROOT = path.resolve(__dirname, "..");
const SHA = "faaebad690f06cba6693e16ab569148f10077134";
const REPO = "seuput-inc/momo";

function makeGreenJobs(overrides: Array<{ name: string; status?: string; conclusion?: string }> = []) {
	const overrideMap = new Map(overrides.map(entry => [entry.name, entry]));
	const jobs = REQUIRED_CI_JOBS.map(name => {
		const ov = overrideMap.get(name);
		return {
			name,
			status: ov?.status ?? "completed",
			conclusion: ov?.conclusion ?? "success",
		};
	});
	// Realistic skipped optional jobs from a standard `batch=true mac=true` ci.yml run.
	jobs.push(
		{ name: "gate / gate", status: "completed", conclusion: "success" },
		{ name: "build", status: "completed", conclusion: "success" },
		{ name: "win-native-bin", status: "completed", conclusion: "success" },
		{ name: "e2e", status: "completed", conclusion: "skipped" },
		{ name: "installer-check", status: "completed", conclusion: "skipped" },
	);
	return { total_count: jobs.length, jobs };
}

function makeRun(overrides: Record<string, unknown> = {}) {
	return {
		id: 46270724433,
		head_sha: SHA,
		status: "completed",
		conclusion: "success",
		event: "workflow_dispatch",
		created_at: "2026-11-29T14:03:32Z",
		head_repository: { full_name: REPO },
		repository: { full_name: REPO },
		...overrides,
	};
}

describe("release-ci-verify", () => {
	it("matches all 12 required job names against ci.yml and mac-checks.yml", () => {
		const ci = parse(fs.readFileSync(path.join(ROOT, ".github/workflows/ci.yml"), "utf8")) as {
			jobs: Record<
				string,
				{
					name?: string;
					uses?: string;
					strategy?: { matrix?: { shard?: number[]; include?: Array<{ name: string }> | string } };
				}
			>;
		};
		const macChecks = parse(fs.readFileSync(path.join(ROOT, ".github/workflows/mac-checks.yml"), "utf8")) as {
			jobs: Record<string, { name?: string }>;
		};

		const derived = new Set<string>();
		// static
		expect(ci.jobs.static).toBeDefined();
		derived.add(ci.jobs.static?.name ?? "static");
		// check matrix
		const checkMatrix = ci.jobs.check?.strategy?.matrix?.include;
		expect(Array.isArray(checkMatrix)).toBe(true);
		for (const item of checkMatrix as Array<{ name: string }>) {
			derived.add(`check (${item.name})`);
		}
		// win-platform shards
		const shards = ci.jobs["win-platform"]?.strategy?.matrix?.shard ?? [];
		for (const shard of shards) {
			derived.add(`win-platform (${shard}/${shards.length})`);
		}
		// native (linux, windows)
		const nativeLegs = String(ci.jobs.native?.strategy?.matrix?.include ?? "");
		expect(nativeLegs).toContain('"name":"linux"');
		expect(nativeLegs).toContain('"name":"windows"');
		derived.add("native (linux)");
		derived.add("native (windows)");
		// mac / ... from mac-checks.yml called via ci.yml's `mac` job
		expect(ci.jobs.mac?.uses).toBe("./.github/workflows/mac-checks.yml");
		derived.add(`mac / ${macChecks.jobs.native?.name ?? "native"}`);
		derived.add(`mac / ${macChecks.jobs["mac-native"]?.name ?? "mac-native"}`);

		expect(REQUIRED_CI_JOBS).toHaveLength(12);
		expect([...REQUIRED_CI_JOBS].sort()).toEqual([...derived].sort());
	});

	describe("selectCandidateRuns", () => {
		it("accepts push and workflow_dispatch runs matching SHA, repo, completed, and success", () => {
			const runs = selectCandidateRuns(
				{
					workflow_runs: [
						makeRun({ id: 100, event: "push", created_at: "2026-11-29T14:00:00Z" }),
						makeRun({ id: 200, event: "workflow_dispatch", created_at: "2026-11-29T14:05:00Z" }),
					],
				},
				{ sha: SHA, repository: REPO },
			);
			expect(runs.map(r => r.id)).toEqual([200, 100]);
		});

		it("rejects pull_request, fork repos, wrong SHA, incomplete, and non-success runs", () => {
			const runs = selectCandidateRuns(
				{
					workflow_runs: [
						makeRun({ id: 1, event: "pull_request" }),
						makeRun({ id: 2, event: "pull_request_target" }),
						makeRun({ id: 3, event: "schedule" }),
						makeRun({ id: 4, head_sha: "0000000000000000000000000000000000000000" }),
						makeRun({ id: 5, head_repository: { full_name: "attacker/momo" } }),
						makeRun({ id: 6, repository: { full_name: "attacker/momo" } }),
						makeRun({ id: 7, status: "in_progress" }),
						makeRun({ id: 8, conclusion: "failure" }),
						makeRun({ id: 9, conclusion: "cancelled" }),
						makeRun({ id: 10, conclusion: "skipped" }),
						makeRun({ id: 11, conclusion: "neutral" }),
					],
				},
				{ sha: SHA, repository: REPO },
			);
			expect(runs).toEqual([]);
		});

		it("caps candidates at maxCandidates newest-first", () => {
			const workflow_runs = Array.from({ length: 8 }, (_, idx) =>
				makeRun({ id: idx + 1, created_at: `2026-11-29T14:0${idx}:00Z` }),
			);
			const runs = selectCandidateRuns({ workflow_runs }, { sha: SHA, repository: REPO, maxCandidates: 5 });
			expect(runs.map(r => r.id)).toEqual([8, 7, 6, 5, 4]);
		});
	});

	describe("verifyRunJobs", () => {
		it("accepts a complete run where all 12 required jobs succeeded and optional jobs were skipped", () => {
			expect(verifyRunJobs(makeGreenJobs())).toEqual({ ok: true });
		});

		it("fails closed when any single required job is missing", () => {
			for (const missing of REQUIRED_CI_JOBS) {
				const payload = makeGreenJobs();
				const jobs = payload.jobs.filter(job => job.name !== missing);
				const verdict = verifyRunJobs({ total_count: jobs.length, jobs });
				expect(verdict.ok, missing).toBe(false);
			}
		});

		it("fails closed when a required job is skipped or neutral", () => {
			for (const conclusion of ["skipped", "neutral"]) {
				const verdict = verifyRunJobs(makeGreenJobs([{ name: "mac / native (macos arm64)", conclusion }]));
				expect(verdict.ok, conclusion).toBe(false);
			}
		});

		it("fails closed when any job in the run has a disallowed conclusion or incomplete status", () => {
			for (const conclusion of DISALLOWED_JOB_CONCLUSIONS) {
				const payload = makeGreenJobs();
				payload.jobs.push({ name: "mac / mac-smoke", status: "completed", conclusion });
				payload.total_count = payload.jobs.length;
				expect(verifyRunJobs(payload).ok, conclusion).toBe(false);
			}
			const incomplete = makeGreenJobs();
			incomplete.jobs.push({ name: "mac / memory", status: "in_progress", conclusion: "" });
			incomplete.total_count = incomplete.jobs.length;
			expect(verifyRunJobs(incomplete).ok).toBe(false);
		});

		it("fails closed when pagination could truncate jobs (total_count > 100 or > received)", () => {
			const over100 = makeGreenJobs();
			over100.total_count = 101;
			expect(verifyRunJobs(over100).ok).toBe(false);

			const truncated = makeGreenJobs();
			truncated.total_count = truncated.jobs.length + 1;
			expect(verifyRunJobs(truncated).ok).toBe(false);
		});
	});

	describe("verifyCiForSha", () => {
		it("verifies an exact-SHA green run and falls through partial runs to find a full 12-job run", async () => {
			const calls: string[] = [];
			const fakeFetch = (async (url: string) => {
				calls.push(url);
				if (url.includes("/actions/workflows/ci.yml/runs")) {
					return new Response(
						JSON.stringify({
							workflow_runs: [
								// Newest run is push (missing mac jobs)
								makeRun({ id: 902, event: "push", created_at: "2026-11-29T14:10:00Z" }),
								// Previous run is full batch+mac dispatch
								makeRun({ id: 901, event: "workflow_dispatch", created_at: "2026-11-29T14:05:00Z" }),
							],
						}),
						{ status: 200 },
					);
				}
				if (url.includes("/actions/runs/902/jobs")) {
					const partial = makeGreenJobs();
					const jobs = partial.jobs.filter(job => !job.name.startsWith("mac / "));
					return new Response(JSON.stringify({ total_count: jobs.length, jobs }), { status: 200 });
				}
				if (url.includes("/actions/runs/901/jobs")) {
					return new Response(JSON.stringify(makeGreenJobs()), { status: 200 });
				}
				return new Response("not found", { status: 404 });
			}) as typeof fetch;

			const res = await verifyCiForSha({ repository: REPO, sha: SHA, token: "tok", fetchImpl: fakeFetch });
			expect(res).toMatchObject({ verified: true, runId: 901 });
			expect(calls[0]).toContain(`head_sha=${SHA}&status=completed&per_page=20`);
			expect(calls[1]).toContain("/actions/runs/902/jobs?per_page=100");
			expect(calls[2]).toContain("/actions/runs/901/jobs?per_page=100");
		});

		it("fails closed without throwing on API HTTP errors, network errors, malformed JSON, or missing inputs", async () => {
			const httpErr = await verifyCiForSha({
				repository: REPO,
				sha: SHA,
				token: "tok",
				fetchImpl: (async () => new Response("rate limited", { status: 403 })) as typeof fetch,
			});
			expect(httpErr.verified).toBe(false);

			const netErr = await verifyCiForSha({
				repository: REPO,
				sha: SHA,
				token: "tok",
				fetchImpl: (async () => {
					throw new Error("ECONNRESET");
				}) as typeof fetch,
			});
			expect(netErr.verified).toBe(false);

			const badJson = await verifyCiForSha({
				repository: REPO,
				sha: SHA,
				token: "tok",
				fetchImpl: (async () => new Response("not json", { status: 200 })) as typeof fetch,
			});
			expect(badJson.verified).toBe(false);

			const missingToken = await verifyCiForSha({ repository: REPO, sha: SHA, token: "" });
			expect(missingToken.verified).toBe(false);
		});
	});
});
