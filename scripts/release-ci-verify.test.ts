import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { afterAll, describe, expect, it } from "vitest";
import { parse } from "yaml";
import {
	crateFilterCoverage,
	unitTestLegs,
	WINDOWS_AGENTCTL_PARTS,
} from "../.github/actions/native-check/unit-shard.mjs";
import {
	ALLOWED_OPTIONAL_JOB_CONCLUSIONS,
	CI_WORKFLOW_PATH,
	MAC_MAIN_WORKFLOW_PATH,
	REQUIRED_CI_JOBS,
	REQUIRED_CORE_CI_JOBS,
	REQUIRED_MAC_CI_JOBS,
	releaseOnlyParent,
	reusePlan,
	selectCandidateRuns,
	verifyCiForSha,
	verifyReleaseCi,
	verifyRunJobs,
} from "./release-ci-verify.mjs";

const ROOT = path.resolve(__dirname, "..");
const SHA = "faaebad690f06cba6693e16ab569148f10077134";
const REPO = "seuput-inc/momo";
const TOOLING = "./.github/workflows/omp-vitest.yml";
const tooling = parse(fs.readFileSync(path.join(ROOT, TOOLING), "utf8")).jobs;
const yaml = (file: string) => parse(fs.readFileSync(path.join(ROOT, ".github", file), "utf8"));
const expr = (text: string) => `\${{ ${text} }}`;

function expandJobDisplayName(
	template: string | undefined,
	fallbackId: string,
	matrix: Record<string, string | number> = {},
) {
	const raw = template ?? fallbackId;
	return raw.replace(/\$\{\{\s*matrix\.([A-Za-z0-9_]+)\s*\}\}/g, (_, key: string) => {
		if (!(key in matrix)) throw new Error(`Missing matrix key ${key} for template "${raw}"`);
		return String(matrix[key]);
	});
}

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
	// Realistic skipped/neutral optional jobs from a standard `batch=true mac=true` ci.yml run.
	jobs.push(
		{ name: "gate / gate", status: "completed", conclusion: "success" },
		{ name: "e2e", status: "completed", conclusion: "skipped" },
		{ name: "installer-check", status: "completed", conclusion: "neutral" },
	);
	return { total_count: jobs.length, jobs };
}

function makeRun(overrides: Record<string, unknown> = {}) {
	return {
		id: 46270724433,
		path: CI_WORKFLOW_PATH,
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

const WINDOWS_JOB = "win-e2e / win-e2e (1)";
const MAC_MEMORY_JOB = "mac / memory";
const MAC_CORE_JOB = "mac / mac-smoke";
const DIGEST = "a".repeat(64);
const MAC_CORE_ARTIFACT = `macos-core-${SHA}-${DIGEST}`;
/** What a green first attempt of a `batch mac win_e2e` dispatch on dev keeps for the release. */
const KEPT = [`windows-core-${SHA}-${DIGEST}`, `ai-memory-Windows-${SHA}`, `ai-memory-macOS-${SHA}`, MAC_CORE_ARTIFACT];

describe("release-ci-verify", () => {
	it("accepts Windows binaries only from the exact dev dispatch with a green Windows job and full gate", async () => {
		const stored = KEPT.map(name => ({ name, expired: false }));
		async function verify(overrides = {}, conclusion = "success", artifacts: unknown = stored, status = 200) {
			const run = makeRun({ head_branch: "dev", run_attempt: 1, ...overrides });
			const jobs = makeGreenJobs();
			jobs.jobs.push({ name: WINDOWS_JOB, status: "completed", conclusion });
			jobs.total_count++;
			const fetchImpl = (async (url: string) =>
				url.includes(`/runs/${run.id}/artifacts?`)
					? status === 0
						? Promise.reject(new Error("socket closed"))
						: Response.json({ artifacts }, { status })
					: Response.json(
							url.includes("/jobs?") ? jobs : { total_count: 1, workflow_runs: [run] },
						)) as typeof fetch;
			return verifyReleaseCi({ repository: REPO, sha: SHA, token: "tok", fetchImpl });
		}
		expect(await verify()).toMatchObject({ verified: true, via: "exact", windowsRunId: makeRun().id });
		for (const [result, reason] of [
			// v0.18.38 (run 51316508832): the candidate's CI ran on a probe branch.
			[await verify({ head_branch: "probe/branch" }), "on probe/branch, not a dispatch on dev"],
			[await verify({ event: "push" }), "is a push on dev"],
			[await verify({}, "skipped"), "did not succeed (skipped)"],
			[await verify({}, "neutral"), "did not succeed (neutral)"],
			// v0.18.34 (run 51039937615): the dev run was green but kept no build.
			[await verify({}, "success", []), "no unexpired windows-core or ai-memory-Windows artifact"],
			[
				await verify({}, "success", [{ ...stored[0], expired: true }, stored[1]]),
				"no unexpired windows-core artifact",
			],
			[
				await verify({}, "success", [{ ...stored[0], name: "windows-core-other-digest" }, stored[1]]),
				"windows-core",
			],
			// v0.18.39 (run 51358284920): the dev run built the memory binary for 11 min and kept only the core.
			[await verify({}, "success", [stored[0], stored[2]]), "no unexpired ai-memory-Windows artifact"],
			[await verify({}, "success", [stored[0], { ...stored[1], expired: true }]), "no unexpired ai-memory-Windows"],
			[
				await verify({}, "success", [stored[0], { ...stored[1], name: `${stored[1].name}-other` }]),
				"no unexpired ai-memory-Windows",
			],
			[await verify({}, "success", null), "no unexpired windows-core or ai-memory-Windows artifact"],
			[await verify({}, "success", stored, 500), "returned HTTP 500"],
			// The run stays verified: a failed lookup must not send the release back to every test group.
			[await verify({}, "success", stored, 0), "socket closed"],
		] as const) {
			expect(result.verified).toBe(true);
			expect(result).not.toHaveProperty("windowsRunId");
			expect(result).toMatchObject({ windowsReason: expect.stringContaining(reason) });
		}
		expect(await verify({}, "failure")).toMatchObject({ verified: false });
	});

	describe("which green run supplies the builds", () => {
		interface FakeRun {
			id: number;
			windows?: string;
			first?: string;
			macMemory?: string;
			macMemoryFirst?: string;
			macCore?: string;
			macCoreFirst?: string;
			stored?: boolean;
			macArtifact?: { name: string; expired: boolean };
			run?: Record<string, unknown>;
			jobsStatus?: number;
		}
		/** Runs newest first. First-attempt conclusions identify the jobs that actually uploaded the builds. */
		async function verify(runs: FakeRun[]) {
			const asked: string[] = [];
			const listed = runs.map(({ id, run }, index) =>
				makeRun({
					id,
					head_branch: "dev",
					run_attempt: 1,
					created_at: `2026-12-23T0${9 - index}:00:00Z`,
					...run,
				}),
			);
			const fetchImpl = (async (url: string) => {
				asked.push(url);
				const of = runs.find(({ id }) => url.includes(`/runs/${id}/`));
				if (!of) return Response.json({ total_count: listed.length, workflow_runs: listed });
				if (url.includes("/artifacts?")) {
					const names = of.stored === false ? [] : KEPT;
					const artifacts = names.map(name =>
						name === MAC_CORE_ARTIFACT && of.macArtifact ? of.macArtifact : { name, expired: false },
					);
					return Response.json({ artifacts });
				}
				if (url.includes("/attempts/1/jobs?")) {
					// The first attempt of a rerun holds the failure that was rerun.
					const jobs = [
						{ name: "native (linux unit)", conclusion: "failure" },
						{ name: WINDOWS_JOB, conclusion: of.first },
						{ name: MAC_MEMORY_JOB, conclusion: of.macMemoryFirst ?? "success" },
						{ name: MAC_CORE_JOB, conclusion: of.macCoreFirst ?? "success" },
					];
					return Response.json({ total_count: jobs.length, jobs });
				}
				const jobs = makeGreenJobs([{ name: MAC_CORE_JOB, conclusion: of.macCore ?? "success" }]);
				jobs.jobs.push(
					{ name: WINDOWS_JOB, status: "completed", conclusion: of.windows ?? "success" },
					{ name: MAC_MEMORY_JOB, status: "completed", conclusion: of.macMemory ?? "success" },
				);
				jobs.total_count = jobs.jobs.length;
				return Response.json(jobs, { status: of.jobsStatus ?? 200 });
			}) as typeof fetch;
			return { asked, result: await verifyReleaseCi({ repository: REPO, sha: SHA, token: "tok", fetchImpl }) };
		}

		it("reuses a rerun's build only when the Windows job passed in the first attempt", async () => {
			// v0.18.37 (run 51208272431): two unrelated jobs were rerun.
			const unrelated = await verify([{ id: 11, run: { run_attempt: 2 }, first: "success" }]);
			expect(unrelated.result).toMatchObject({ verified: true, windowsRunId: 11 });
			// The stored build failed its tests; the second attempt may have passed on a restored cache.
			for (const first of ["failure", "cancelled", undefined]) {
				const { result } = await verify([{ id: 11, run: { run_attempt: 2 }, first }]);
				expect(result).toMatchObject({
					verified: true,
					windowsReason: expect.stringContaining("did not pass in the first attempt"),
				});
				expect(result).not.toHaveProperty("windowsRunId");
				// Each build answers for its own job.
				expect(result).toMatchObject({ macMemoryRunId: 11 });
			}
			const single = await verify([{ id: 11 }]);
			expect(single.result).toMatchObject({ windowsRunId: 11, macMemoryRunId: 11, macCoreRunId: 11 });
			expect(single.asked.filter(url => url.includes("/attempts/"))).toEqual([]);
			expect(new Set(single.asked).size).toBe(single.asked.length);
		});

		it("holds the macOS memory build to its own job, in the first attempt and an unexpired artifact", async () => {
			const rerun = { id: 11, run: { run_attempt: 2 }, first: "success" };
			for (const [run, reason] of [
				[{ ...rerun, macMemoryFirst: "failure" }, `"${MAC_MEMORY_JOB}" did not pass in the first attempt`],
				[{ id: 11, macMemory: "skipped" }, `"${MAC_MEMORY_JOB}" did not succeed (skipped)`],
			] as const) {
				const { result } = await verify([run]);
				expect(result).toMatchObject({ windowsRunId: 11, macMemoryReason: expect.stringContaining(reason) });
				expect(result).not.toHaveProperty("macMemoryRunId");
			}
			const { result } = await verify([{ id: 11, stored: false }]);
			expect(result).toMatchObject({ macMemoryReason: expect.stringContaining("no unexpired ai-memory-macOS") });
		});

		it("takes macOS CLI and core only from the exact dev dispatch whose first smoke passed", async () => {
			const rerun = { id: 11, run: { run_attempt: 2 }, first: "success" };
			expect((await verify([rerun])).result).toMatchObject({ macCoreRunId: 11 });
			for (const [run, reason] of [
				[{ ...rerun, macCoreFirst: "failure" }, `"${MAC_CORE_JOB}" did not pass in the first attempt`],
				[{ id: 11, run: { head_branch: "probe/check" } }, "not a dispatch on dev"],
				[{ id: 11, run: { event: "push" } }, "not a dispatch on dev"],
				[{ id: 11, macArtifact: { name: MAC_CORE_ARTIFACT, expired: true } }, "no unexpired macos-core"],
				[
					{ id: 11, macArtifact: { name: `macos-core-other-${DIGEST}`, expired: false } },
					"no unexpired macos-core",
				],
				[{ id: 11, macArtifact: { name: `macos-core-${SHA}-partial`, expired: false } }, "no unexpired macos-core"],
			] as const) {
				const { result } = await verify([run]);
				expect(result).toMatchObject({ verified: true, macCoreReason: expect.stringContaining(reason) });
				expect(result).not.toHaveProperty("macCoreRunId");
			}
			const older = await verify([{ id: 22, macCore: "skipped" }, { id: 11 }]);
			expect(older.result).toMatchObject({ verified: true, runId: 11, macCoreRunId: 11 });
			expect((await verify([{ id: 11, macCore: "failure" }])).result).toMatchObject({ verified: false });
		});

		it("reports optional reuse without requiring a dev run or stored binaries", async () => {
			const all = reusePlan(SHA, (await verify([{ id: 11 }])).result);
			expect(all).toEqual([
				expect.stringContaining("ci.yml run 11 verified"),
				"Can reuse the Windows core and memory builds from run 11.",
				"Can reuse the macOS memory build from run 11.",
				"Can reuse the macOS core build from run 11.",
			]);
			const none = reusePlan(SHA, (await verify([{ id: 11, stored: false }])).result);
			expect(none.slice(1)).toEqual([
				expect.stringMatching(
					/^Use main's cache or build the Windows core.*no unexpired windows-core or ai-memory-Windows artifact/,
				),
				expect.stringMatching(/^Use main's cache or build the macOS memory.*no unexpired ai-memory-macOS artifact/),
				expect.stringMatching(/^Use main's cache or build the macOS core.*no unexpired macos-core artifact/),
			]);
			const macOnly = reusePlan(SHA, (await verify([{ id: 11, macMemory: "skipped" }])).result);
			expect(macOnly.filter(line => line.startsWith("Use main"))).toEqual([expect.stringContaining("macOS memory")]);
			expect(reusePlan(SHA, { verified: false, reason: "no run" })).toEqual([
				`Running all release.yml verification jobs for ${SHA} (no run).`,
			]);
		});

		it("takes an older green run's build when the newest has none", async () => {
			const { result } = await verify([{ id: 22, windows: "skipped", stored: false }, { id: 11 }]);
			expect(result).toMatchObject({ verified: true, runId: 22, windowsRunId: 11 });
			const probe = await verify([{ id: 22, run: { head_branch: "probe/x" } }, { id: 11 }]);
			expect(probe.result).toMatchObject({ verified: true, runId: 22, windowsRunId: 11 });
		});

		it("keeps the newest green run's verdict when no run holds a build, or an older one cannot be read", async () => {
			const none = await verify([
				{ id: 22, windows: "skipped", stored: false },
				{ id: 11, stored: false },
			]);
			expect(none.result).toMatchObject({ verified: true, runId: 22 });
			expect(none.result).not.toHaveProperty("windowsRunId");
			const unread = await verify([
				{ id: 22, windows: "skipped", stored: false },
				{ id: 11, jobsStatus: 500 },
			]);
			expect(unread.result).toMatchObject({
				verified: true,
				runId: 22,
				windowsReason: expect.stringContaining("run 11: jobs API returned HTTP 500"),
			});
		});
	});

	it("defaults to a full release gate without warning that CI is missing", () => {
		const script = path.join(ROOT, "scripts/release-ci-verify.mjs");
		const env = { ...process.env, GITHUB_REPOSITORY: "", GITHUB_SHA: "", GH_TOKEN: "", GITHUB_OUTPUT: "" };
		const { status, stdout } = spawnSync(process.execPath, [script], { env, encoding: "utf8" });
		expect(status).toBe(0);
		expect(stdout).toMatch(/^::notice::Running all release\.yml verification jobs/);
		expect(stdout).not.toMatch(/::warning::|NOT READY/);
	});

	describe("prepare's one recheck after mac-main cleanup", () => {
		const active = makeRun({ status: "in_progress", conclusion: null });
		const options = { repository: REPO, sha: SHA, token: "test" };
		const other = "0".repeat(40);
		const git = () => `${SHA} ${other} ${"1".repeat(40)}`; // A merge like v0.18.68 has no eligible parent.
		type Run = Record<string, unknown> & { status: string };
		function api(runs: Run[], jobs = makeGreenJobs(), status = 200) {
			const calls: string[] = [];
			const fetchImpl = (async (url: string) => {
				calls.push(url);
				if (url.includes("/jobs?")) return Response.json(jobs);
				const listed = runs.filter(run => !url.includes("status=completed") || run.status === "completed");
				return Response.json({ total_count: listed.length, workflow_runs: listed }, { status });
			}) as typeof fetch;
			return { calls, fetchImpl };
		}

		it("keeps only unfinished runs of this SHA and does not retry a failed lookup or an existing verdict", async () => {
			const first = (runs: Run[], status = 200) =>
				verifyReleaseCi({
					...options,
					git,
					includePending: true,
					fetchImpl: api(runs, undefined, status).fetchImpl,
				});
			expect(
				await first([
					active,
					{ ...active, id: 2, head_sha: other },
					{ ...active, id: 3, event: "pull_request" },
					makeRun({ id: 4, conclusion: "failure" }),
				]),
			).toMatchObject({ verified: false, pending: [active.id] });
			for (const result of [
				await first([]),
				await first([active], 503),
				await first([active, makeRun({ id: 5 })]),
				await first([active, { ...active, id: "invalid" }]),
			]) {
				expect(!result.verified && result.pending?.length).toBeFalsy();
			}
		});

		it("keeps the original parent verdict and never retries errors from git or the parent lookup", async () => {
			const first = async (git: (args: string[]) => string, status = 200) => {
				const fetchImpl = (async (url: string) => {
					if (url.includes("/jobs?")) return Response.json(makeGreenJobs());
					const parent = url.includes(`head_sha=${other}`);
					const run = parent ? makeRun({ id: 8, head_sha: other }) : active;
					return Response.json({ total_count: 1, workflow_runs: [run] }, { status: parent ? status : 200 });
				}) as typeof fetch;
				return verifyReleaseCi({ ...options, fetchImpl, git, includePending: true });
			};
			const eligible = (args: string[]) => (args[0] === "rev-list" ? `${SHA} ${other}` : "");
			expect(await first(eligible)).toMatchObject({ verified: true, via: "parent", runId: 8 });
			expect(await first(eligible, 503)).toMatchObject({ verified: false, pending: undefined });
			expect(await first(() => "invalid")).toMatchObject({ verified: false, pending: undefined });
			expect(
				await first(() => {
					throw new Error("unreadable checkout");
				}),
			).toMatchObject({ verified: false, pending: undefined });
		});

		it("accepts the same run finishing during cleanup without reading artifacts or considering new runs", async () => {
			const run = makeRun({ head_branch: "dev", run_attempt: 1 });
			const { fetchImpl, calls } = api([makeRun({ id: run.id + 1 }), run]);
			const result = await verifyCiForSha({ ...options, fetchImpl, recheckIds: [active.id] });
			expect(result).toMatchObject({ verified: true, runId: active.id });
			expect(calls).toEqual([
				expect.stringContaining(`ci.yml/runs?head_sha=${SHA}`),
				expect.stringContaining(`/runs/${active.id}/jobs?`),
			]);
		});

		it("leaves all release checks in place on uncertain or incomplete evidence", async () => {
			const missing = makeGreenJobs();
			missing.jobs.shift();
			missing.total_count--;
			for (const { fetchImpl, calls } of [
				api([active]),
				api([]),
				api([makeRun({ conclusion: "failure" })]),
				api([makeRun({ head_sha: other })]),
				api([makeRun({ id: 2 })]),
				api([makeRun()], undefined, 503),
				api([makeRun()], missing),
				api([makeRun()], makeGreenJobs([{ name: "static", conclusion: "skipped" }])),
			]) {
				const result = await verifyCiForSha({ ...options, fetchImpl, recheckIds: [active.id] });
				expect(result.verified, calls.join(", ")).toBe(false);
				expect(calls.filter(url => url.includes("ci.yml/runs"))).toHaveLength(1);
			}
		});

		it("rechecks only pending IDs immediately after cleanup and keeps build outputs on the first step", () => {
			const { steps, outputs } = yaml("workflows/release.yml").jobs.prepare;
			const drain = steps.findIndex((step: { name?: string }) => step.name === "Cancel duplicate mac-main runs");
			expect(drain).toBeGreaterThan(0);
			const recheck = steps[drain + 1];
			expect(recheck.id).toBe("recheck");
			expect(recheck.if).toBe(
				"steps.meta.outputs.release == 'true' && steps.meta.outputs.ci_verified == 'false' && steps.meta.outputs.pending_ci != ''",
			);
			expect(recheck.env.PENDING_CI).toBe(expr("steps.meta.outputs.pending_ci"));
			expect(recheck.run.trim()).toBe("node scripts/release-ci-verify.mjs --recheck || true");
			expect(outputs.ci_verified).toBe(expr("steps.recheck.outputs.verified || steps.meta.outputs.ci_verified"));
			expect(outputs.ci_verified_via).toBe(
				expr("steps.recheck.outputs.verified == 'true' && 'exact' || steps.meta.outputs.ci_verified_via"),
			);
			for (const key of ["mac_core_run", "mac_memory_run", "windows_run"])
				expect(outputs[key]).toBe(expr(`steps.meta.outputs.${key}`));
		});
	});

	it("tells release.yml which run holds each build and which builds need a cache lookup", () => {
		const dir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-ci-builds-"));
		try {
			const jobs = makeGreenJobs();
			for (const name of [WINDOWS_JOB, MAC_MEMORY_JOB])
				jobs.jobs.push({ name, status: "completed", conclusion: "success" });
			jobs.total_count = jobs.jobs.length;
			const run = makeRun({ head_branch: "dev", run_attempt: 1 });
			const prepare = (kept: string[]) => {
				const artifacts = kept.map(name => ({ name, expired: false }));
				const preload = path.join(dir, "fetch.mjs");
				fs.writeFileSync(
					preload,
					`globalThis.fetch = async url => Response.json(
						url.includes("/artifacts?") ? ${JSON.stringify({ artifacts })}
						: url.includes("/jobs?") ? ${JSON.stringify(jobs)}
						: ${JSON.stringify({ total_count: 1, workflow_runs: [run] })});`,
				);
				const output = path.join(dir, "output");
				fs.writeFileSync(output, "");
				const { status, stdout } = spawnSync(
					process.execPath,
					["--import", pathToFileURL(preload).href, path.join(ROOT, "scripts/release-ci-verify.mjs")],
					{
						env: {
							...process.env,
							GITHUB_REPOSITORY: REPO,
							GITHUB_SHA: SHA,
							GH_TOKEN: "t",
							GITHUB_OUTPUT: output,
						},
						encoding: "utf8",
					},
				);
				expect(status).toBe(0);
				expect(stdout).not.toMatch(/::warning::|NOT READY/);
				return {
					outputs: fs.readFileSync(output, "utf8"),
					missing: stdout.match(/^::notice::Use main.*$/gm) ?? [],
				};
			};
			const { id } = run;
			expect(prepare(KEPT)).toEqual({
				outputs: `windows_run=${id}\nmac_memory_run=${id}\nmac_core_run=${id}\n`,
				missing: [],
			});
			const coreOnly = prepare(KEPT.slice(0, 1));
			expect(coreOnly.outputs).toBe("");
			expect(coreOnly.missing).toHaveLength(3);
			expect(prepare(KEPT.slice(0, 2))).toEqual({
				outputs: `windows_run=${id}\n`,
				missing: [expect.stringContaining("macOS memory build"), expect.stringContaining("macOS core")],
			});
		} finally {
			fs.rmSync(dir, { recursive: true, force: true });
		}
	});

	describe("the memory action", () => {
		interface Step {
			id?: string;
			name?: string;
			uses?: string;
			if?: string;
			run?: string;
			env?: Record<string, string>;
			with?: Record<string, string>;
			"continue-on-error"?: boolean;
		}
		const action = yaml("actions/memory/action.yml");
		const steps: Step[] = action.runs.steps;
		const at = (match: (step: Step) => boolean | undefined) => {
			const index = steps.findIndex(match);
			expect(index).toBeGreaterThan(-1);
			return index;
		};
		const byId = (id: string) => steps[at(step => step.id === id)];

		it("keeps only what main cached or the first attempt on dev compiled", () => {
			const { CANDIDATE, SOURCE } = byId("inputs").env ?? {};
			for (const condition of [
				"github.event_name == 'workflow_dispatch'",
				"github.ref == 'refs/heads/dev'",
				"github.workflow == 'ci'",
				`contains(fromJSON('["win-e2e", "memory"]'), github.job)`,
				"github.run_attempt == '1'",
			])
				expect(CANDIDATE).toContain(condition);
			expect(CANDIDATE).not.toContain("||");
			for (const input of ["native/memory/**", "build-memory.ts", "memory-prompt.ts", "redactor.ts"])
				expect(SOURCE).toContain(input);

			const restore = byId("memory-cache");
			expect(restore.with?.key).toBe(expr("steps.inputs.outputs.main"));
			expect(restore.with?.["restore-keys"]).toBe(
				expr("steps.inputs.outputs.candidate != 'true' && steps.inputs.outputs.branch || ''"),
			);
			const save = steps[at(step => step.uses?.startsWith("actions/cache/save@"))];
			expect(save.with?.key).toBe(
				expr("github.ref == 'refs/heads/main' && steps.inputs.outputs.main || steps.inputs.outputs.branch"),
			);
			const upload = steps[at(step => step.uses?.startsWith("actions/upload-artifact@"))];
			expect(upload.if).toBe("steps.inputs.outputs.candidate == 'true'");
			expect(upload.with?.name).toBe(byId("ci-download").with?.name);
			expect(upload.with?.name).toBe(`ai-memory-${expr("runner.os")}-${expr("github.sha")}`);
			// One writer of the cache names: a copy saving under main's name from a branch would undo the split.
			for (const file of fs.readdirSync(path.join(ROOT, ".github"), { recursive: true, encoding: "utf8" })) {
				if (!/\.ya?ml$/.test(file) || path.basename(path.dirname(file)) === "memory") continue;
				const source = fs.readFileSync(path.join(ROOT, ".github", file), "utf8");
				expect(source, file).not.toMatch(/ai-memory-(bin|branch)-|run build:memory$/m);
			}
		});

		it("checks the bytes whatever their source, before any cache save or upload", () => {
			const check = at(step => step.run === "bun run build:memory -- --check");
			expect(steps[check].if).toBeUndefined();
			expect(steps[check]["continue-on-error"]).toBeUndefined();
			const download = byId("ci-download");
			expect(download.if).toBe("inputs.ci-run != '' && steps.memory-cache.outputs.cache-matched-key == ''");
			expect(download["continue-on-error"]).toBe(true);
			expect(download.with).toMatchObject({ "run-id": expr("inputs.ci-run"), "digest-mismatch": "error" });
			expect(byId("memory-build").if).toContain("steps.ci-stage.outcome != 'success'");
			for (const id of ["ci-download", "ci-stage", "memory-build"])
				expect(steps.indexOf(byId(id))).toBeLessThan(check);
			for (const use of ["actions/cache/save@", "actions/upload-artifact@"])
				expect(at(step => step.uses?.startsWith(use))).toBeGreaterThan(check);
		});

		it.skipIf(process.platform === "win32")("stages a runnable binary from an artifact, which keeps no modes", () => {
			const work = fs.mkdtempSync(path.join(os.tmpdir(), "momo-ci-memory-"));
			try {
				const stage = (runnerOs: string, dir: string, files: string[]) => {
					const from = path.join(work, runnerOs, "temp/ci-ai-memory", dir);
					const cwd = path.join(work, runnerOs, "checkout");
					fs.mkdirSync(from, { recursive: true });
					fs.mkdirSync(cwd, { recursive: true });
					for (const file of files) fs.writeFileSync(path.join(from, file), file, { mode: 0o644 });
					const env = { ...process.env, RUNNER_OS: runnerOs, RUNNER_TEMP: path.join(work, runnerOs, "temp") };
					const { status } = spawnSync("bash", ["-c", byId("ci-stage").run ?? ""], { cwd, env, encoding: "utf8" });
					return { status, to: path.join(cwd, "resources/ai-memory-bin", dir) };
				};
				for (const [runnerOs, dir, binary] of [
					["macOS", "darwin-arm64", "ai-memory"],
					["Windows", "win32-x64", "ai-memory.exe"],
				]) {
					const { status, to } = stage(runnerOs, dir, [binary, "ai-memory.build.json", "unexpected"]);
					expect(status, runnerOs).toBe(0);
					expect(fs.readdirSync(to).sort()).toEqual([binary, "ai-memory.build.json"].sort());
					expect(fs.statSync(path.join(to, binary)).mode & 0o111).not.toBe(0);
				}
				// A partial artifact fails this step alone, and the build then replaces what it left.
				expect(stage("partial", "darwin-arm64", ["ai-memory"]).status).not.toBe(0);
				expect(byId("ci-stage")["continue-on-error"]).toBe(true);
			} finally {
				fs.rmSync(work, { recursive: true, force: true });
			}
		});

		it("feeds both of a release's memory builds, only from the commit's own accepted run", () => {
			const { jobs } = yaml("workflows/release.yml");
			for (const [job, output] of [
				["bins-win", "windows_run"],
				["mac", "mac_memory_run"],
			]) {
				const step = jobs[job].steps.find((item: Step) => item.uses === "./.github/actions/memory");
				expect(step.with["ci-run"]).toBe(
					`\${{ needs.prepare.outputs.ci_verified == 'true' && needs.prepare.outputs.ci_verified_via == 'exact' && needs.prepare.outputs.${output} || '' }}`,
				);
				// Reads another run's artifact.
				expect(jobs[job].permissions.actions).toBe("read");
				expect(jobs.prepare.outputs[output]).toBe(`\${{ steps.meta.outputs.${output} }}`);
			}
			// The two candidate jobs reach the action under the job names the verifier requires.
			expect(yaml("workflows/ci.yml").jobs.mac.uses).toBe("./.github/workflows/mac-checks.yml");
			for (const [file, job] of [
				["mac-checks", "memory"],
				["windows-app-set", "win-e2e"],
			])
				expect(
					yaml(`workflows/${file}.yml`).jobs[job].steps.some(
						(item: Step) => item.uses === "./.github/actions/memory",
					),
				).toBe(true);
		});
	});

	it("passes only the exact commit's accepted core builds to the matching producers", () => {
		const { jobs } = yaml("workflows/release.yml");
		for (const [job, output] of [
			["bins-win", "windows_run"],
			["bins-mac", "mac_core_run"],
		]) {
			const core = jobs[job].steps.find(
				(step: { uses?: string; with?: { native?: string } }) =>
					step.uses === "./.github/actions/install" && step.with?.native === "true",
			);
			expect(core.name).toBe("Stage checked native binaries");
			expect(core.if).toBe(job === "bins-win" ? "matrix.kind == 'core'" : undefined);
			expect(core.with["ci-run"]).toBe(
				`\${{ needs.prepare.outputs.ci_verified == 'true' && needs.prepare.outputs.ci_verified_via == 'exact' && needs.prepare.outputs.${output} || '' }}`,
			);
			expect(jobs[job].permissions.actions).toBe("read");
			expect(jobs.prepare.outputs[output]).toBe(`\${{ steps.meta.outputs.${output} }}`);
		}
		const smoke = yaml("workflows/mac-checks.yml").jobs["mac-smoke"];
		expect(smoke.steps).toContainEqual(expect.objectContaining({ uses: "./.github/actions/shell-mac-inputs" }));
		expect(yaml("actions/shell-mac-inputs/action.yml").runs.steps).toContainEqual(
			expect.objectContaining({
				uses: "./.github/actions/install",
				with: expect.objectContaining({ native: "true" }),
			}),
		);
	});

	describe("checked native builds for release", () => {
		const action = yaml("actions/install/action.yml");
		const steps = action.runs.steps;
		const find = (id: string) => steps.find((step: { id?: string }) => step.id === id);
		const download = find("ci-download");
		const stage = find("ci-stage");
		it("never seeds the native binary dependency cache from a fixture-only build (#1162)", () => {
			const toolchain = steps.find((step: { uses?: string }) => step.uses === "./.github/actions/native-toolchain");
			expect(toolchain.with["shared-key"]).toBe(
				expr(
					"(steps.native-cache.outputs.cache-hit == 'true' || steps.ci-stage.outcome == 'success') && " +
						"'shell-policy-only' || (runner.os == 'macOS' && 'native-bin-mac-v2' || 'native-bin')",
				),
			);
		});

		it("keeps Windows core on the checked binary and dependency caches without compiler snapshots", () => {
			const build = find("native-build");
			const producer = yaml("workflows/release.yml").jobs["bins-win"];
			expect(JSON.stringify([action, producer])).not.toMatch(
				/compiler-state|windows-compiler-key|CARGO_INCREMENTAL/,
			);
			const toolchain = steps.findIndex(
				(step: { uses?: string }) => step.uses === "./.github/actions/native-toolchain",
			);
			expect(toolchain).toBeGreaterThan(-1);
			expect(steps.indexOf(build)).toBeGreaterThan(toolchain);
			expect(build.run).toContain(".sourceSha256 == $digest");
			expect(build.run).not.toMatch(/CARGO_PROFILE_RELEASE|RUSTFLAGS|GITHUB_ENV/);
		});

		it("keeps the Preview cache key and installs only full Chromium on misses", () => {
			const steps: { id?: string; run?: string; with?: { key?: string } }[] =
				yaml("workflows/release.yml").jobs.tauri.steps;
			expect(steps.find(step => step.id === "pw-cache")?.with?.key).toBe(
				`pw-chromium-${expr("runner.os")}-${expr("runner.arch")}-${expr("steps.pw-ver.outputs.version")}`,
			);
			const browser = steps.find(step => step.run?.includes("MOMO_PREVIEW_TEST_BROWSER="))?.run;
			expect(browser).toContain("chromium.executablePath()");
			expect(browser).toContain("playwright install --no-shell chromium");
			expect(browser).toContain("--ignored --exact real_chromium_preview");
		});

		it.each([
			[0, 0],
			[1, 0],
			[0, 1],
			[1, 1],
		])("joins both Mac test processes and propagates host=%i preview=%i", (host, preview) => {
			const steps: { if?: string; run?: string; env?: Record<string, string> }[] =
				yaml("workflows/release.yml").jobs.tauri.steps;
			const step = steps.find(item => item.run?.includes("MOMO_PREVIEW_TEST_BROWSER="));
			expect(step?.if).toBe("matrix.mode == 'test'");
			expect(step?.env?.HOST_TEST_ROOT).toBe(`${expr("runner.temp")}/momo-profile`);
			expect(step?.run).toMatch(
				/test_host &[\s\S]*test_preview &[\s\S]*wait "\$host_pid"[\s\S]*wait "\$preview_pid"/,
			);
			const script = `
				bun() { echo /bin/bash; }
				mkdir() { :; }
				cargo() {
					case "$*" in
						"test --locked --manifest-path native/momo/crates/tauri-shell/Cargo.toml")
							echo "host:$MOMO_PROFILE_TEST_ROOT"
							return ${host} ;;
						"test --locked --manifest-path native/momo/crates/shell-preview/Cargo.toml --test browser -- --ignored --exact real_chromium_preview")
							echo "preview:$MOMO_PREVIEW_TEST_SCRATCH"
							return ${preview} ;;
						*) exit 99 ;;
					esac
				}
				${step?.run}
			`;
			const result = spawnSync("bash", ["-c", script], {
				encoding: "utf8",
				env: { ...process.env, RUNNER_OS: "macOS", HOST_TEST_ROOT: "profile", RUNNER_TEMP: "runner" },
			});
			expect(result.stdout.trim().split(/\r?\n/).sort()).toEqual([
				"host:profile",
				"preview:runner/preview-browser-fixture",
			]);
			expect(result.status, result.stderr).toBe(host || preview);
		});

		it("keeps the #1107 package-free producers and makes cache writes follow their required uploads", () => {
			expect(action.inputs["release-producer"].default).toBe("false");
			expect(action.outputs["native-cache-key"].value).toBe(
				expr(
					"inputs.release-producer == 'true' && steps.native-cache.outputs.cache-hit != 'true' && steps.native-cache.outputs.cache-primary-key || ''",
				),
			);
			expect(
				steps.findLast((step: { with?: { path?: string } }) => step.with?.path === ".cache/momo-bin").if,
			).toContain("inputs.release-producer != 'true'");
			const { jobs } = yaml("workflows/release.yml");
			for (const [id, platform] of [
				["bins-win", "Windows"],
				["bins-mac", "macOS"],
			]) {
				const producer = jobs[id];
				expect(producer.needs).toBe("prepare");
				expect(producer.if).toBe("needs.prepare.outputs.release == 'true'");
				const core = producer.steps.find((step: { id?: string }) => step.id === "core");
				expect(core.with).toMatchObject({ packages: "false", native: "true", "release-producer": "true" });
				expect(core.with.policy).toBeUndefined();
				const upload = producer.steps.findIndex(
					(step: { name?: string }) => step.name === `Upload checked ${platform} binaries`,
				);
				expect(upload).toBeGreaterThan(producer.steps.indexOf(core));
				expect(producer.steps[upload].with).toMatchObject({
					"compression-level": 1,
					"if-no-files-found": "error",
					overwrite: true,
				});
				expect(producer.steps[upload + 1]).toMatchObject({
					if: "steps.core.outputs.native-cache-key != ''",
					uses: expect.stringMatching(/^actions\/cache\/save@/),
					with: { path: ".cache/momo-bin", key: expr("steps.core.outputs.native-cache-key") },
				});
				expect(jobs.publish.if).toContain(`needs.${id}.result == 'success'`);
			}
		});

		it("rebuilds on a failed transfer and always checks staged bytes before saving or uploading", () => {
			const build = find("native-build");
			const check = steps.find((step: { run?: string }) => step.run?.includes("build-native.ts --check"));
			const save = steps.findLast((step: { with?: { key?: string } }) => step.with?.key?.startsWith("momo-bin-"));
			const upload = steps.find((step: { uses?: string }) => step.uses?.startsWith("actions/upload-artifact@"));
			expect(upload.if).toBe(
				"steps.native-build.outcome == 'success' && steps.native-inputs.outputs.candidate == 'true'",
			);
			// The candidate's job never restores finished binaries, so a green one always built and kept its own.
			const { CANDIDATE } = find("native-inputs").env;
			expect(CANDIDATE).toBe(
				expr(
					"github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/dev' && github.workflow == 'ci' && " +
						"github.run_attempt == '1' && ((runner.os == 'Windows' && github.job == 'win-e2e') || (runner.os == 'macOS' && github.job == 'mac-smoke'))",
				),
			);
			const restore = find("native-cache");
			expect(restore.if).toBe("inputs.native == 'true' && steps.native-inputs.outputs.candidate != 'true'");
			expect(save.with.key).toBe(restore.with.key);
			expect(upload.with.path).toBe(`.cache/momo-bin/${expr("steps.native-inputs.outputs.target")}`);
			expect(upload.with["retention-days"]).toBe(1);
			expect(upload.with["if-no-files-found"]).toBe("error");
			expect(download.with.name).toBe(upload.with.name);
			expect(download.with.name).toBe(expr("steps.native-inputs.outputs.artifact"));
			expect(download.if).toContain("inputs.ci-run != ''");
			expect(download.if).toContain("steps.native-cache.outputs.cache-hit != 'true'");
			expect(download.with["run-id"]).toBe(expr("inputs.ci-run"));
			expect(download.with["github-token"]).toContain("github.token");
			expect(download.with["digest-mismatch"]).toBe("error");
			expect(download["continue-on-error"]).toBe(true);
			expect(download.with.path).toBe(`${expr("runner.temp")}/ci-core`);
			expect(stage.if).toBe("steps.ci-download.outcome == 'success'");
			expect(stage.env.TARGET).toBe(expr("steps.native-inputs.outputs.target"));
			expect(build.if).toContain("steps.ci-stage.outcome != 'success'");
			const toolchain = steps.find((step: { uses?: string }) => step.uses === "./.github/actions/native-toolchain");
			expect(toolchain.if).toContain("steps.ci-stage.outcome != 'success'");
			expect(toolchain.if).toContain("steps.policy-cache.outputs.cache-hit != 'true'");
			expect(build.run).toContain("scripts/measure-native-build.ps1");
			expect(check.if).toBe("inputs.native == 'true'");
			expect(check["continue-on-error"]).toBeUndefined();
			expect(steps.indexOf(check)).toBeGreaterThan(steps.indexOf(stage));
			expect(steps.indexOf(check)).toBeGreaterThan(steps.indexOf(build));
			expect(steps.indexOf(save)).toBeGreaterThan(steps.indexOf(check));
			expect(steps.indexOf(upload)).toBeGreaterThan(steps.indexOf(check));
		});

		it.skipIf(process.platform === "win32")(
			"names the exact build and stages only the record and runnable CLI/core",
			() => {
				const work = fs.mkdtempSync(path.join(os.tmpdir(), "momo-ci-core-"));
				try {
					for (const [runner, target, suffix] of [
						["macOS", "darwin-arm64", ""],
						["Windows", "win32-x64", ".exe"],
					]) {
						const cwd = path.join(work, runner);
						const env = {
							...process.env,
							RUNNER_OS: runner,
							RUNNER_TEMP: cwd,
							GITHUB_OUTPUT: path.join(cwd, "output"),
							GITHUB_SHA: SHA,
							CANDIDATE: "true",
						};
						const from = path.join(cwd, "ci-core");
						fs.mkdirSync(from, { recursive: true });
						execFileSync("bash", ["-c", `bun() { echo ${DIGEST}; }\n${find("native-inputs").run}`], { cwd, env });
						const output = fs.readFileSync(env.GITHUB_OUTPUT, "utf8").trim().split("\n");
						expect(output).toContain(`artifact=${runner.toLowerCase()}-core-${SHA}-${DIGEST}`);
						expect(output).toContain(`target=${target}`);
						expect(output).toContain(`digest=${DIGEST}`);
						expect(output).toContain("candidate=true");
						const files = ["momo.build.json", `momo${suffix}`, `momo-core${suffix}`];
						for (const file of [...files, "extra"])
							fs.writeFileSync(path.join(from, file), file, { mode: 0o644 });
						const run = () => spawnSync("bash", ["-c", stage.run], { cwd, env: { ...env, TARGET: target } });
						expect(run().status).toBe(0);
						const to = path.join(cwd, ".cache/momo-bin", target);
						expect(fs.readdirSync(to).sort()).toEqual([...files].sort());
						for (const file of files) expect(fs.readFileSync(path.join(to, file), "utf8")).toBe(file);
						if (runner === "macOS")
							for (const file of files.slice(1))
								expect(fs.statSync(path.join(to, file)).mode & 0o111).not.toBe(0);
						fs.unlinkSync(path.join(from, files[2]));
						expect(run().status).not.toBe(0);
					}
				} finally {
					fs.rmSync(work, { recursive: true, force: true });
				}
			},
		);
	});

	it("runs all tooling alongside the renderer and requires it for publication", () => {
		for (const file of ["ci", "release"]) {
			const source = fs.readFileSync(path.join(ROOT, ".github/workflows", `${file}.yml`), "utf8");
			const { jobs } = parse(source);
			expect(jobs.tooling).toMatchObject({ uses: TOOLING, needs: jobs.check.needs, if: jobs.check.if });
			expect(jobs.check.strategy.matrix.include.map((entry: { args: string }) => entry.args)).toEqual([
				"--project=renderer --shard=1/2",
				"--project=renderer --shard=2/2",
			]);
			expect(source).not.toMatch(/win-platform|mac-native|win-native-bin/);
			if (file === "release") {
				for (const gate of ["check", "tooling", "native", "readers", "mac-smoke", "win-smoke", "windows-app-set"]) {
					expect(jobs.publish.needs).toContain(gate);
					expect(jobs.publish.if).toContain(`needs.${gate}.result`);
				}
				for (const result of ["skipped", "success"]) {
					expect(jobs.publish.if).toContain(
						`needs.check.result == '${result}' && needs.tooling.result == '${result}'`,
					);
				}
				expect(source.match(/verify-no-node\.ts artifact/g)).toHaveLength(2);
			}
		}
	});

	it("keeps 67 jobs with 65 on the full release path, including each Windows agentctl group (#1134)", () => {
		const { jobs } = yaml("workflows/release.yml");
		// Without prior CI only readers and the parent-CI Linux producer are inactive.
		const gates = Object.keys(jobs).filter(id => !["publish", "prune", "readers", "bins-linux"].includes(id));
		for (const id of gates) {
			expect(jobs.publish.needs, id).toContain(id);
			expect(jobs.publish.if, id).toContain(`needs.${id}.result == 'success'`);
			expect(jobs[id]["continue-on-error"], id).toBeUndefined();
		}
		const windows = yaml("workflows/windows-app-set.yml").jobs;
		const shards = /release_set && '(\[[\d,]+\])'/.exec(windows["win-e2e"].strategy.matrix.shard);
		expect(shards).not.toBeNull();
		const count = (ids: string[]) =>
			ids.reduce((sum, id) => {
				if (id === "tooling")
					return sum + 1 + tooling.shard.strategy.matrix.shard.length + tooling.stock.strategy.matrix.shard.length;
				if (id === "windows-app-set") return sum + 1 + JSON.parse(shards?.[1] ?? "[]").length;
				if (id === "native-win-agentctl") {
					expect(jobs[id].strategy.matrix.group).toBe(
						expr("fromJSON(needs.native-win-agentctl-build.outputs.groups)"),
					);
					return sum + Object.values(WINDOWS_AGENTCTL_PARTS).reduce((n, parts) => n + parts, 0);
				}
				const matrix = jobs[id].strategy?.matrix;
				return sum + (matrix?.include ?? matrix?.mode ?? [id]).length;
			}, 0);
		expect(jobs.prune.needs).toContain("publish");
		expect(count([...gates, "publish", "prune"])).toBe(65);
		expect(count(Object.keys(jobs))).toBe(67);
	});

	it("shares one Linux native build between both tooling shards and installs the tested omp", () => {
		expect(Object.keys(tooling).sort()).toEqual(["bins-linux", "shard", "stock"]);
		for (const job of [tooling["bins-linux"], tooling.shard]) {
			expect(job["runs-on"]).toBe("ubuntu-latest");
			expect(job.if).toBeUndefined();
			expect(job["continue-on-error"]).toBeUndefined();
			expect(job.steps).toContainEqual({
				uses: "./.github/actions/install",
				with: { native: "true", policy: "true" },
			});
		}
		expect(tooling.shard.needs).toBe("bins-linux");
		expect(tooling.shard.strategy).toEqual({ "fail-fast": false, matrix: { shard: ["1/2", "2/2"] } });
		expect(tooling.stock.needs).toBeUndefined();
		expect(tooling.stock.strategy).toEqual({
			"fail-fast": false,
			matrix: { shard: ["1/6", "2/6", "3/6", "4/6", "5/6", "6/6"] },
		});
		expect(tooling.stock.steps).toContainEqual({ uses: "./.github/actions/install" });
		for (const [job, group] of [
			[tooling.stock, "stock"],
			[tooling.shard, "remaining"],
		] as const) {
			expect(job["runs-on"]).toBe("ubuntu-latest");
			expect(job.if).toBeUndefined();
			expect(job["continue-on-error"]).toBeUndefined();
			expect(job.steps).toContainEqual({ uses: "./.github/actions/install-omp" });
			const test = job.steps.find((step: { run?: string }) => step.run?.includes("bun run test:platform"));
			expect(test.env).toEqual({ MOMO_TOOLING_GROUP: group });
			expect(test.run.trim().split("\n")).toEqual([
				'test -x "$HOME/.bun/bin/omp"',
				...(group === "remaining"
					? [
							'test -x "$MOMO_TEST_SHELL_POLICY"',
							"test -x .cache/momo-bin/linux-x64/momo",
							"test -x .cache/momo-bin/linux-x64/momo-core",
						]
					: []),
				`bun run test:platform --shard=\${{ matrix.shard }}${group === "stock" ? " --no-file-parallelism" : ""}`,
			]);
		}
		expect(JSON.parse(fs.readFileSync(path.join(ROOT, "package.json"), "utf8")).scripts["test:platform"]).toBe(
			"vitest run --project=tooling",
		);
	});

	it("shortens only the prepared v0.1.0 stand-in feed countdown and requires a real automatic install (#1110)", () => {
		const script = fs.readFileSync(path.join(ROOT, "scripts/shell-move/win-update-real.ps1"), "utf8");
		expect(script).toContain(
			"$releaseFeed = $UsePreparedBaseline -and $Mode -eq 'feed' -and $FeedScript -and $OldVersion -eq '0.1.0'",
		);
		expect(script).toContain("if ($releaseFeed) { $appEnv.OMP_DEV_UPDATE_AUTO_COUNTDOWN_MS = '5000' }");
		expect(script).not.toMatch(/OMP_DEV_UPDATE_(?:AUTO_MAX_WAIT|STAGED|MODE)/);
		expect(script).toContain("'check found', 'download verified', 'swap helper', 'swap result'");
		expect(script).toContain("Check ($scheduler.details.event -contains 'countdown')");
		expect(script).toContain("$_.details.event -eq 'install' -and $_.details.trigger -eq 'auto'");
		expect(script).toContain("Check ($result.details.trigger -eq 'auto')");
		expect(script).toContain("Check ($result.details.outcome -eq 'installed')");
	});

	it("publishes the size and SHA-512 of both actual installer files", () => {
		const { jobs } = yaml("workflows/release.yml");
		const metadata = jobs.publish.steps.find((step: { name?: string }) => step.name === "Append update metadata");
		expect(metadata.if).toBeUndefined();
		expect(metadata["continue-on-error"]).toBeUndefined();
		const dir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-release-metadata-"));
		try {
			for (const sub of ["notes", "dist", "src/shared"]) fs.mkdirSync(path.join(dir, sub), { recursive: true });
			const compatibility = "src/shared/app-compatibility.json";
			fs.copyFileSync(path.join(ROOT, compatibility), path.join(dir, compatibility));
			const mac = "momo-mac-arm64.dmg";
			const windows = "momo-windows-setup.exe";
			for (const name of [mac, windows]) fs.writeFileSync(path.join(dir, "dist", name), `\0${name}\r\n`);
			execFileSync("bash", ["-c", metadata.run], { cwd: dir, env: { ...process.env, VERSION: "1.2.3" } });
			const notes = fs.readFileSync(path.join(dir, "notes/notes.md"), "utf8");
			const { files } = JSON.parse(/<!-- momo-update (.+) -->/.exec(notes)?.[1] ?? "{}");
			for (const [os, name] of Object.entries({ mac, windows })) {
				const bytes = fs.readFileSync(path.join(dir, "dist", name));
				expect(files[os]).toMatchObject({
					name,
					size: bytes.length,
					sha512: createHash("sha512").update(bytes).digest("base64"),
				});
			}
		} finally {
			fs.rmSync(dir, { recursive: true, force: true });
		}
	});

	it("overlaps package verification with both update downloads but never launches an unchecked candidate (#628)", () => {
		const { jobs } = yaml("workflows/release.yml");
		const action = (name: string) => yaml(`actions/${name}/action.yml`).runs.steps;
		const [wait, download, verified] = action("update-candidate");
		expect(wait.run).toContain('"Upload update candidate" --required');
		expect(download.uses).toBe("./.github/actions/run-artifact");
		expect(download.with.name).toContain("inputs.producer");
		// The producer's last check, after which only failure reports run (windows-release-workflow.test.ts).
		expect(verified.run).toContain('"Prove the shipped app has no WebDriver server" --required');
		expect(jobs["win-update-real"].strategy.matrix.mode).toEqual(["installer", "feed"]);
		for (const [os, gate, updater, prerequisite] of [
			["mac", "release-update-mac", "mac-update-candidate", "tauri-mac-clippy"],
			["win", "win-update-real", "win-update-real", "build"],
		]) {
			expect(jobs[gate].needs).toEqual(["prepare", prerequisite]);
			expect(jobs[gate].permissions.actions).toBe("read");
			expect(jobs[gate].steps.at(-1).uses).toBe(`./.github/actions/${updater}`);
			const steps = jobs[os].steps;
			const names = steps.map((step: { name?: string }) => step.name);
			const upload = names.indexOf("Upload update candidate");
			expect(names.indexOf("Package")).toBeGreaterThan(-1);
			expect(upload).toBeGreaterThan(names.indexOf("Package"));
			expect(steps[upload].with).toMatchObject({ name: `momo-${os}`, "compression-level": 0, overwrite: true });
			const verify = names.indexOf(os === "mac" ? "Verify bundle" : "Verify package");
			expect(verify).toBeGreaterThan(upload);
			if (os === "mac") {
				expect(steps[verify].run).toContain("codesign --verify --deep --strict");
				expect(steps[verify].run).toContain(".certificateSha1 scripts/mac-signing.json");
				expect(steps[verify].run).toContain("certificate root = H");
			}
			expect(names.indexOf("Prove the shipped app has no WebDriver server")).toBeGreaterThan(verify);
			const joinStep = `"Upload checked ${os === "mac" ? "macOS" : "Windows"} binaries" --required`;
			expect(steps.some((step: { run?: string }) => step.run?.includes(joinStep))).toBe(true);
			const stages = action(updater);
			const join = stages.findIndex((step: { uses?: string }) => step.uses === "./.github/actions/update-candidate");
			expect(join).toBeGreaterThan(0);
			expect(stages[join].with.producer).toBe(os);
			expect(stages[join - 1].run).toContain(
				os === "mac" ? 'ci-check-update-dmg.sh "$W/old.dmg"' : "-PrepareBaseline",
			);
			expect(stages[join + 1].run).toContain(
				os === "mac" ? 'ci-check-update-dmg.sh "$NEXT_DMG"' : "-UsePreparedBaseline",
			);
			for (const required of [os, gate]) {
				expect(jobs.publish.needs).toContain(required);
				expect(jobs.publish.if).toContain(`needs.${required}.result == 'success'`);
			}
		}
		expect(jobs.publish.needs).toContain("bins-win");
		expect(jobs.publish.if).toContain("needs.bins-win.result == 'success'");
	});

	describe("release.yml selective reruns (#668)", () => {
		const { jobs } = parse(fs.readFileSync(path.join(ROOT, ".github/workflows/release.yml"), "utf8"));
		const gate = jobs.publish.steps.find(
			(step: { name?: string }) => step.name === "Match parallel gates to the latest producers",
		);
		const filter = /jq -e --arg prior "\$PRIOR" '([^']+)'/.exec(gate.run)?.[1];

		// Run 49394112227, filter=latest. GitHub cloned the successful mac and mac-smoke
		// rows into attempt 2 with their original completion times and new attempt numbers.
		const completed = {
			build: "21:13:59",
			"bins-mac": "21:15:40",
			mac: "21:19:54",
			"mac-smoke": "21:21:30",
			"release-update-mac": "21:31:01",
			win: "21:18:08",
			"win-smoke": "21:20:00",
			"win-update-real (feed)": "21:21:16",
			"win-update-real (installer)": "21:19:16",
			"bins-win (windows, core)": "21:17:25",
			"bins-win (windows, release)": "21:16:00",
			"bins-win (windows, test-automation)": "21:14:02",
			"bins-win (windows, memory)": "21:14:04",
			"windows-app-set / win-e2e (1)": "21:20:21",
			"windows-app-set / win-e2e (2)": "21:20:18",
			"windows-app-set / win-e2e (3)": "21:30:42",
			"windows-app-set / win-e2e (4)": "21:20:20",
			"windows-app-set / win-e2e (5)": "21:20:32",
			"windows-app-set / win-e2e (6)": "21:20:30",
			"windows-app-set / win-e2e (7)": "21:20:30",
			"windows-app-set / win-e2e (8)": "21:20:30",
		};
		const bundleWait = "Wait for the checked app bundle";
		function job(name: string, time: string) {
			const completed_at = `2026-12-14T${time}Z`;
			let step: string | undefined;
			if (name === "mac" || name === "win") step = "Prove the shipped app has no WebDriver server";
			if (name === "bins-mac") step = "Upload checked macOS binaries";
			if (name.startsWith("bins-win (")) step = "Upload checked Windows binaries";
			if (name.startsWith("windows-app-set /")) step = bundleWait;
			return {
				name,
				status: "completed",
				conclusion: "success",
				run_attempt: 2,
				completed_at,
				steps: step ? [{ name: step, conclusion: "success", completed_at }] : [],
			};
		}
		const rows = Object.entries(completed).map(([name, time]) => job(name, time));
		function completedAt(name: string, time: string) {
			return rows.map(row => (row.name === name ? job(name, time) : row));
		}
		function verify(entries = rows, prior = true, total = entries.length) {
			if (!filter) throw new Error("Missing publish jq filter");
			const result = spawnSync("jq", ["-e", "--arg", "prior", String(prior), filter], {
				input: JSON.stringify({ total_count: total, jobs: entries }),
				encoding: "utf8",
			});
			if (result.error) throw result.error;
			if (result.status === null) throw new Error(`jq terminated by ${result.signal}`);
			return result.status;
		}

		it("accepts fresh evidence, including completions within the same second", () => {
			expect(gate.if).toBe("github.run_attempt != '1'");
			expect(gate.run).toContain("jobs?filter=latest");
			expect(verify()).toBe(0);
			expect(verify(rows.map(row => job(row.name, completed.build)))).toBe(0);
		});

		const producers = rows.filter(row => row.steps.length && row.steps[0].name !== bundleWait);
		it.each(producers)("allows a slow cache save on $name", producer => {
			const late = job(producer.name, "21:32:00");
			const post = { name: "Post Swatinem/rust-cache", conclusion: "success", completed_at: late.completed_at };
			// Keep both job and cache completion fixed. Only the upload or verification moves.
			const withSteps = (steps: typeof producer.steps) =>
				rows.map(row => (row === producer ? { ...late, steps: [...steps, post] } : row));
			expect(verify(withSteps(producer.steps))).toBe(0);
			expect(verify(withSteps(late.steps))).not.toBe(0);
		});

		it("requires one successful, dated join step and a successful producer", () => {
			const producer = job("bins-mac", completed["bins-mac"]);
			const [step] = producer.steps;
			const check = (steps: typeof producer.steps, conclusion = "success") =>
				verify(rows.map(row => (row.name === producer.name ? { ...row, steps, conclusion } : row)));
			expect(check([step], "failure")).not.toBe(0);
			expect(check([])).not.toBe(0);
			expect(check([step, step])).not.toBe(0);
			expect(check([{ ...step, conclusion: "skipped" }])).not.toBe(0);
			expect(check([{ ...step, completed_at: "invalid" }])).not.toBe(0);
		});

		it.each([
			["mac", "21:13:58"],
			["win", "21:17:24"],
			["mac-smoke", "21:19:53"],
			["win-smoke", "21:18:07"],
			["release-update-mac", "21:19:53"],
			["win-update-real (feed)", "21:18:07"],
			["win-update-real (installer)", "21:18:07"],
			["windows-app-set / win-e2e (1)", "21:17:24"],
			["windows-app-set / win-e2e (2)", "21:17:24"],
			["windows-app-set / win-e2e (3)", "21:17:24"],
			["windows-app-set / win-e2e (4)", "21:17:24"],
			["windows-app-set / win-e2e (5)", "21:17:24"],
			["windows-app-set / win-e2e (6)", "21:17:24"],
			["windows-app-set / win-e2e (7)", "21:17:24"],
			["windows-app-set / win-e2e (8)", "21:17:24"],
		])("rejects a cloned %s that finished before its producer despite matching run_attempt", (name, time) => {
			expect(verify(completedAt(name, time))).not.toBe(0);
		});

		it.each(["core", "release", "memory"])("rejects a package predating a rebuilt Windows %s", kind => {
			expect(verify(completedAt(`bins-win (windows, ${kind})`, "21:18:09"))).not.toBe(0);
		});

		it("rejects a replaced bundle, a newer Mac core and a test host newer than its smoke", () => {
			expect(verify(completedAt("build", "21:18:09"))).not.toBe(0);
			expect(verify(completedAt("bins-mac", "21:19:55"))).not.toBe(0);
			expect(verify(completedAt("bins-win (windows, test-automation)", "21:20:01"))).not.toBe(0);
		});

		it.each([1, 2, 3, 4, 5, 6, 7, 8])(
			"requires shard %i to join the latest successful build before taking out",
			n => {
				const name = `windows-app-set / win-e2e (${n})`;
				const check = (steps: (typeof rows)[number]["steps"]) =>
					verify(rows.map(row => (row.name === name ? { ...row, steps } : row)));
				// Even a late-finishing shard is stale if it took the bundle before a rebuild.
				const [wait] = job(name, completed.build).steps;
				expect(check([wait])).toBe(0);
				expect(check(job(name, "21:13:58").steps)).not.toBe(0);
				expect(check([])).not.toBe(0);
				expect(check([wait, wait])).not.toBe(0);
				expect(check([{ ...wait, conclusion: "skipped" }])).not.toBe(0);
			},
		);

		it.each(["core", "test-automation", "memory"])(
			"rejects the app set if only %s was rebuilt after shard 2",
			kind => {
				expect(verify(completedAt(`bins-win (windows, ${kind})`, "21:20:19"))).not.toBe(0);
			},
		);

		it("requires fresh smoke even when the first release has no previous app to update", () => {
			const withoutUpdates = (entries: typeof rows) => entries.filter(row => !row.name.includes("update"));
			expect(verify(withoutUpdates(rows), false)).toBe(0);
			expect(verify(withoutUpdates(completedAt("mac", "21:22:00")), false)).not.toBe(0);
		});

		it("fails closed on a truncated page or ambiguous, failed or undated evidence", () => {
			expect(verify(rows, true, rows.length + 1)).not.toBe(0);
			expect(verify(rows.slice(1))).not.toBe(0);
			expect(verify([...rows, rows[0]])).not.toBe(0);
			expect(verify([{ ...rows[0], conclusion: "failure" }, ...rows.slice(1)])).not.toBe(0);
			expect(verify([{ ...rows[0], completed_at: "invalid" }, ...rows.slice(1)])).not.toBe(0);
		});
	});

	it("keeps retired desktop runtime steps out of workflows and composite actions", () => {
		const github = path.join(ROOT, ".github");
		for (const file of fs.readdirSync(github, { recursive: true, encoding: "utf8" })) {
			if (!/\.ya?ml$/.test(file)) continue;
			const source = fs.readFileSync(path.join(github, file), "utf8");
			expect(source, file).not.toMatch(
				/src\/main\b|out\/main\b|resources\/node\b|build:node|MOMO_(TAURI_TEST_)?NODE\b|^\s*electron:|ELECTRON_CACHE|electron\/install\.js/im,
			);
		}
	});

	it("requires the three platform builds before reusing CI for release", () => {
		expect(REQUIRED_CORE_CI_JOBS).toEqual(expect.arrayContaining(["build", "tooling / bins-linux", "build-windows"]));
		expect(REQUIRED_MAC_CI_JOBS).toContain(MAC_CORE_JOB);
	});

	it("expands the CI and reusable workflow job names to every required job", () => {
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
			jobs: Record<
				string,
				{ name?: string; strategy?: { matrix?: { shard?: number[]; include?: Array<{ name: string }> } } }
			>;
		};

		const derived: string[] = [];

		// Static checks and both renderer shards.
		for (const id of ["static", "build", "build-windows"]) {
			expect(ci.jobs[id]).toBeDefined();
			derived.push(expandJobDisplayName(ci.jobs[id].name, id));
		}

		const checkMatrix = ci.jobs.check?.strategy?.matrix?.include;
		expect(Array.isArray(checkMatrix)).toBe(true);
		expect(ci.jobs.check?.name).toBeDefined();
		for (const item of checkMatrix as Array<{ name: string }>) {
			derived.push(expandJobDisplayName(ci.jobs.check?.name, "check", { name: item.name }));
		}

		// Reusable workflow jobs carry the caller's name as a prefix.
		const caller = expandJobDisplayName(ci.jobs.tooling?.name, "tooling");
		derived.push(`${caller} / ${expandJobDisplayName(tooling["bins-linux"].name, "bins-linux")}`);
		for (const name of ["stock", "shard"]) {
			for (const shard of tooling[name].strategy.matrix.shard) {
				derived.push(`${caller} / ${expandJobDisplayName(tooling[name].name, name, { shard })}`);
			}
		}

		// Native Linux and Windows legs from the matrix expression.
		const nativeLegsExpr = String(ci.jobs.native?.strategy?.matrix?.include ?? "");
		expect(ci.jobs.native?.name).toBeDefined();
		const nativeNames = [...nativeLegsExpr.matchAll(/"name":"([^"]+)"/g)].map(match => match[1] ?? "");
		expect(nativeNames.sort()).toEqual([
			"linux clippy",
			"linux integration",
			"linux unit",
			"windows clippy",
			"windows integration",
			"windows unit 1/2",
			"windows unit 2/2",
		]);
		for (const name of nativeNames) {
			derived.push(expandJobDisplayName(ci.jobs.native?.name, "native", { name }));
		}

		// mac-checks.yml runs two Clippy jobs and three jobs with unit tests.
		expect(ci.jobs.mac?.uses).toBe("./.github/workflows/mac-checks.yml");
		const macCallerName = expandJobDisplayName(ci.jobs.mac?.name, "mac");
		expect(macChecks.jobs["mac-smoke"]).toBeDefined();
		derived.push(`${macCallerName} / ${expandJobDisplayName(macChecks.jobs["mac-smoke"].name, "mac-smoke")}`);
		const macNativeMatrix = macChecks.jobs.native?.strategy?.matrix?.include ?? [];
		expect(macNativeMatrix).toHaveLength(5);
		for (const item of macNativeMatrix) {
			derived.push(
				`${macCallerName} / ${expandJobDisplayName(macChecks.jobs.native?.name, "native", { name: item.name })}`,
			);
		}
		expect(REQUIRED_CI_JOBS).toHaveLength(27);
		expect([...REQUIRED_CI_JOBS].sort()).toEqual([...derived].sort());
	});

	// A CI run accepted here stands in for release.yml's own `native` job (ci_verified), so its native legs must run every
	// lib crate's unit tests on each OS exactly once: a `unit-crates` split needs its complement on another leg (#638).
	it("accepts only CI native legs that run every lib crate's unit tests exactly once per OS", () => {
		type Leg = { os?: string; name?: string; checks?: string; shard?: string; "unit-crates"?: string };
		type Job = { "runs-on"?: string; steps?: Array<{ uses?: string; with?: Record<string, unknown> }> };
		const read = (file: string) =>
			parse(fs.readFileSync(path.join(ROOT, file), "utf8")) as { jobs: Record<string, Job> };
		const ciNative = read(".github/workflows/ci.yml").jobs.native as Job & {
			strategy: { matrix: { include: string } };
		};
		const macNative = read(".github/workflows/mac-checks.yml").jobs.native as Job & {
			strategy: { matrix: { include: Leg[] } };
		};
		const ciLegs = [...String(ciNative.strategy.matrix.include).matchAll(/\{"os":[^}]*\}/g)].map(
			match => JSON.parse(match[0]) as Leg,
		);
		const macLegs = macNative.strategy.matrix.include.map(leg => ({ ...leg, os: macNative["runs-on"] }));
		expect(macLegs.map(leg => `mac / native (${leg.name})`).sort()).toEqual(
			REQUIRED_MAC_CI_JOBS.filter(name => name !== MAC_CORE_JOB).sort(),
		);

		// An unsplit unit job also covers each crate once, but exceeded the Mac runner's 25-minute limit.
		const release = yaml("workflows/release.yml").jobs;
		const releaseMac = [release.native, release["native-mac-rest"]]
			.flatMap(job => job.strategy.matrix.include as Leg[])
			.filter(leg => leg.os === "macos-latest");
		const macTests = macLegs.filter(leg => leg.checks === "unit" || leg.checks === "integration");
		expect(macTests).toHaveLength(releaseMac.length);
		expect(macTests).toEqual(expect.arrayContaining(releaseMac));

		const byOs = new Map<string, Leg[]>();
		for (const [job, legs] of [
			[ciNative, ciLegs],
			[macNative, macLegs],
		] as const) {
			const inputs = job.steps?.find(item => item.uses === "./.github/actions/native-check")?.with ?? {};
			for (const leg of legs) {
				for (const key of ["checks", "shard", "unit-crates"] as const)
					if (key in leg) expect(inputs[key], `${leg.name}: ${key}`).toBe(`\${{ matrix.${key} }}`);
				byOs.set(String(leg.os), [...(byOs.get(String(leg.os)) ?? []), leg]);
			}
		}
		expect([...byOs.keys()].sort()).toEqual(["macos-latest", "ubuntu-latest", "windows-latest"]);
		for (const [os, legs] of byOs) {
			const runs = unitTestLegs(
				legs.map(leg => ({ checks: String(leg.checks), shard: leg.shard, unitCrates: leg["unit-crates"] })),
			);
			expect(crateFilterCoverage(runs), os).toEqual([]);
		}
	});

	describe("selectCandidateRuns", () => {
		it("accepts push and workflow_dispatch runs matching path, SHA, repo (case-insensitive), completed, and success", () => {
			const selected = selectCandidateRuns(
				{
					total_count: 2,
					workflow_runs: [
						makeRun({
							id: 100,
							event: "push",
							created_at: "2026-11-29T14:00:00Z",
							repository: { full_name: "SeuPut-Inc/Momo" },
							head_repository: { full_name: "SEUPUT-INC/MOMO" },
						}),
						makeRun({ id: 200, event: "workflow_dispatch", created_at: "2026-11-29T14:05:00Z" }),
					],
				},
				{ sha: SHA, repository: REPO },
			);
			expect(selected.ok && selected.runs.map(r => r.id)).toEqual([200, 100]);
		});

		it("passes over well-formed runs of the wrong path, SHA, repo provenance, event, status or conclusion", () => {
			const workflow_runs = [
				makeRun({ id: 1, event: "pull_request" }),
				makeRun({ id: 2, event: "pull_request_target" }),
				makeRun({ id: 3, event: "schedule" }),
				makeRun({ id: 4, head_sha: "0000000000000000000000000000000000000000" }),
				makeRun({ id: 5, head_repository: { full_name: "attacker/momo" } }),
				makeRun({ id: 6, repository: { full_name: "attacker/momo" } }),
				// GitHub's own null for a head repository that is gone (a deleted fork).
				makeRun({ id: 7, head_repository: null }),
				makeRun({ id: 11, path: ".github/workflows/other.yml" }),
				makeRun({ id: 13, status: "in_progress", conclusion: null }),
				makeRun({ id: 14, conclusion: "failure" }),
				makeRun({ id: 15, conclusion: "cancelled" }),
				makeRun({ id: 16, conclusion: "skipped" }),
				makeRun({ id: 17, conclusion: "neutral" }),
			];
			const selected = selectCandidateRuns(
				{ total_count: workflow_runs.length, workflow_runs },
				{ sha: SHA, repository: REPO },
			);
			expect(selected).toEqual({ ok: true, runs: [], pending: [13] });
		});

		it("refuses the whole page when any run entry is malformed, instead of passing over it", () => {
			const malformed: Array<[string, unknown]> = [
				["null entry", null],
				["array entry", []],
				["no id", makeRun({ id: undefined })],
				["string id", makeRun({ id: "500" })],
				["zero id", makeRun({ id: 0 })],
				["no path", makeRun({ path: undefined })],
				["no event", makeRun({ event: undefined })],
				["null head_sha", makeRun({ head_sha: null })],
				["no status", makeRun({ status: undefined })],
				["number conclusion", makeRun({ conclusion: 1 })],
				["no conclusion", makeRun({ conclusion: undefined })],
				["no created_at", makeRun({ created_at: undefined })],
				["null repository", makeRun({ repository: null })],
				["no repository", makeRun({ repository: undefined })],
				["repository without full_name", makeRun({ repository: {} })],
				["no head_repository", makeRun({ head_repository: undefined })],
				["head_repository without full_name", makeRun({ head_repository: { name: "momo" } })],
			];
			for (const [label, entry] of malformed) {
				// A green candidate sits next to the bad entry: it must not be picked from a page that is no answer.
				const workflow_runs = [makeRun({ id: 900 }), entry];
				const selected = selectCandidateRuns(
					{ total_count: workflow_runs.length, workflow_runs },
					{ sha: SHA, repository: REPO },
				);
				expect(selected.ok, label).toBe(false);
			}
		});

		it("refuses a page with a missing, non-integer or mismatched total_count", () => {
			const workflow_runs = [makeRun({ id: 900 })];
			for (const total_count of [undefined, null, "1", 1.5, -1, 0, 2, 21]) {
				const selected = selectCandidateRuns({ total_count, workflow_runs }, { sha: SHA, repository: REPO });
				expect(selected.ok, String(total_count)).toBe(false);
			}
			expect(selectCandidateRuns({ total_count: 1, workflow_runs }, { sha: SHA, repository: REPO }).ok).toBe(true);
		});

		it("caps candidates at maxCandidates newest-first", () => {
			const workflow_runs = Array.from({ length: 8 }, (_, idx) =>
				makeRun({ id: idx + 1, created_at: `2026-11-29T14:0${idx}:00Z` }),
			);
			const selected = selectCandidateRuns(
				{ total_count: workflow_runs.length, workflow_runs },
				{ sha: SHA, repository: REPO, maxCandidates: 5 },
			);
			expect(selected.ok && selected.runs.map(r => r.id)).toEqual([8, 7, 6, 5, 4]);
		});
	});

	describe("verifyRunJobs", () => {
		it("accepts a complete run where every required job succeeded and optional jobs are in the safe allowlist", () => {
			expect(ALLOWED_OPTIONAL_JOB_CONCLUSIONS).toEqual(["success", "skipped", "neutral"]);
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
			for (const name of REQUIRED_CI_JOBS) {
				for (const conclusion of ["skipped", "neutral"]) {
					const verdict = verifyRunJobs(makeGreenJobs([{ name, conclusion }]));
					expect(verdict.ok, `${name} ${conclusion}`).toBe(false);
				}
			}
		});

		it("fails closed when any optional job has a conclusion outside the allowlist or incomplete status", () => {
			for (const badConclusion of [
				"failure",
				"cancelled",
				"timed_out",
				"action_required",
				"stale",
				"startup_failure",
				"unknown_future_state",
				"",
				null,
				undefined,
			]) {
				const payload = makeGreenJobs();
				payload.jobs.push({
					name: "mac / memory",
					status: "completed",
					conclusion: badConclusion as unknown as string,
				});
				payload.total_count = payload.jobs.length;
				expect(verifyRunJobs(payload).ok, String(badConclusion)).toBe(false);
			}
			const incomplete = makeGreenJobs();
			incomplete.jobs.push({ name: "mac / memory", status: "in_progress", conclusion: "success" });
			incomplete.total_count = incomplete.jobs.length;
			expect(verifyRunJobs(incomplete).ok).toBe(false);
		});

		it("marks a jobs page malformed when any entry lacks a name or status, even after an unfinished job", () => {
			const bad: Array<[string, unknown]> = [
				["null", null],
				["array", []],
				["no status", { name: "e2e", conclusion: "success" }],
				["null status", { name: "e2e", status: null, conclusion: "success" }],
				["number status", { name: "e2e", status: 1, conclusion: "success" }],
				["no name", { status: "completed", conclusion: "success" }],
				["empty name", { name: "", status: "completed", conclusion: "success" }],
				["number conclusion", { name: "e2e", status: "completed", conclusion: 0 }],
			];
			for (const [label, entry] of bad) {
				const payload = makeGreenJobs();
				// An unfinished job first: a malformed entry after it must still read as no answer.
				const jobs: unknown[] = [
					{ name: "mac / memory", status: "in_progress", conclusion: null },
					...payload.jobs,
					entry,
				];
				expect(verifyRunJobs({ total_count: jobs.length, jobs }), label).toMatchObject({
					ok: false,
					malformed: true,
				});
			}
			for (const total_count of [undefined, null, "17", 16.5, -1]) {
				const { jobs } = makeGreenJobs();
				expect(verifyRunJobs({ total_count, jobs }), String(total_count)).toMatchObject({
					ok: false,
					malformed: true,
				});
			}
		});

		it("fails closed when total_count exceeds 100 or does not exactly match jobs.length", () => {
			const over100 = makeGreenJobs();
			over100.total_count = 101;
			expect(verifyRunJobs(over100).ok).toBe(false);

			const underReported = makeGreenJobs();
			underReported.total_count = underReported.jobs.length + 1;
			expect(verifyRunJobs(underReported).ok).toBe(false);

			const overReported = makeGreenJobs();
			overReported.total_count = overReported.jobs.length - 1;
			expect(verifyRunJobs(overReported).ok).toBe(false);
		});
	});

	describe("verifyCiForSha", () => {
		it("verifies a dev push via paired green ci.yml (core) + mac-main.yml (macOS) runs on the exact SHA", async () => {
			const calls: string[] = [];
			const coreJobs = REQUIRED_CORE_CI_JOBS.map(name => ({ name, status: "completed", conclusion: "success" }));
			const macJobs = REQUIRED_MAC_CI_JOBS.map(name => ({ name, status: "completed", conclusion: "success" }));
			const fakeFetch = (async (url: string) => {
				calls.push(url);
				if (url.includes("/actions/workflows/ci.yml/runs")) {
					return new Response(
						JSON.stringify({
							total_count: 1,
							workflow_runs: [makeRun({ id: 902, event: "push", head_branch: "dev" })],
						}),
						{ status: 200 },
					);
				}
				if (url.includes("/actions/runs/902/jobs")) {
					return new Response(JSON.stringify({ total_count: coreJobs.length, jobs: coreJobs }), { status: 200 });
				}
				if (url.includes("/actions/workflows/mac-main.yml/runs")) {
					return new Response(
						JSON.stringify({
							total_count: 1,
							workflow_runs: [
								makeRun({ id: 903, path: MAC_MAIN_WORKFLOW_PATH, event: "push", head_branch: "dev" }),
							],
						}),
						{ status: 200 },
					);
				}
				if (url.includes("/actions/runs/903/jobs")) {
					return new Response(JSON.stringify({ total_count: macJobs.length, jobs: macJobs }), { status: 200 });
				}
				return new Response("not found", { status: 404 });
			}) as typeof fetch;

			const res = await verifyCiForSha({ repository: REPO, sha: SHA, token: "tok", fetchImpl: fakeFetch });
			expect(res).toMatchObject({ verified: true, runId: 902, macRunId: 903 });
			expect(calls.some(url => url.includes("/actions/workflows/mac-main.yml/runs"))).toBe(true);
		});

		it("fails closed when mac-main.yml returns an API error or missing macOS job after core ci.yml passed", async () => {
			const coreJobs = REQUIRED_CORE_CI_JOBS.map(name => ({ name, status: "completed", conclusion: "success" }));
			const errFetch = (async (url: string) => {
				if (url.includes("/actions/workflows/ci.yml/runs")) {
					return new Response(
						JSON.stringify({
							total_count: 1,
							workflow_runs: [makeRun({ id: 902, event: "push", head_branch: "dev" })],
						}),
						{
							status: 200,
						},
					);
				}
				if (url.includes("/actions/runs/902/jobs")) {
					return new Response(JSON.stringify({ total_count: coreJobs.length, jobs: coreJobs }), { status: 200 });
				}
				if (url.includes("/actions/workflows/mac-main.yml/runs")) {
					return new Response("unavailable", { status: 503 });
				}
				return new Response("not found", { status: 404 });
			}) as typeof fetch;
			const errRes = await verifyCiForSha({ repository: REPO, sha: SHA, token: "tok", fetchImpl: errFetch });
			expect(errRes.verified).toBe(false);
			expect(errRes).not.toHaveProperty("noQualifyingRun");

			const missingMacFetch = (async (url: string) => {
				if (url.includes("/actions/workflows/ci.yml/runs")) {
					return new Response(
						JSON.stringify({
							total_count: 1,
							workflow_runs: [makeRun({ id: 902, event: "push", head_branch: "dev" })],
						}),
						{
							status: 200,
						},
					);
				}
				if (url.includes("/actions/runs/902/jobs")) {
					return new Response(JSON.stringify({ total_count: coreJobs.length, jobs: coreJobs }), { status: 200 });
				}
				if (url.includes("/actions/workflows/mac-main.yml/runs")) {
					return new Response(JSON.stringify({ total_count: 0, workflow_runs: [] }), { status: 200 });
				}
				return new Response("not found", { status: 404 });
			}) as typeof fetch;
			const missRes = await verifyCiForSha({ repository: REPO, sha: SHA, token: "tok", fetchImpl: missingMacFetch });
			expect(missRes).toMatchObject({ verified: false, noQualifyingRun: true });
		});

		it("verifies an exact-SHA green run and falls through partial runs to find a full run", async () => {
			const calls: string[] = [];
			const fakeFetch = (async (url: string) => {
				calls.push(url);
				if (url.includes("/actions/workflows/ci.yml/runs")) {
					return new Response(
						JSON.stringify({
							total_count: 2,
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

			for (const res of [httpErr, netErr, badJson, missingToken]) expect(res).not.toHaveProperty("noQualifyingRun");
		});

		it("answers cleanly with noQualifyingRun only when the API listed no qualifying run or every run fell short", async () => {
			const none = await verifyCiForSha({
				repository: REPO,
				sha: SHA,
				token: "tok",
				fetchImpl: (async () =>
					new Response(JSON.stringify({ total_count: 0, workflow_runs: [] }), { status: 200 })) as typeof fetch,
			});
			expect(none).toMatchObject({ verified: false, noQualifyingRun: true });

			const short = await verifyCiForSha({
				repository: REPO,
				sha: SHA,
				token: "tok",
				fetchImpl: (async (url: string) => {
					if (url.includes("/actions/workflows/ci.yml/runs")) {
						return new Response(JSON.stringify({ total_count: 1, workflow_runs: [makeRun({ id: 7 })] }), {
							status: 200,
						});
					}
					return new Response(JSON.stringify(makeGreenJobs([{ name: "static", conclusion: "failure" }])), {
						status: 200,
					});
				}) as typeof fetch,
			});
			expect(short).toMatchObject({ verified: false, noQualifyingRun: true });
		});

		it("fails closed on a malformed or truncated runs list instead of reading it as no run", async () => {
			for (const body of [
				"{}",
				JSON.stringify({ workflow_runs: null }),
				JSON.stringify({ total_count: 25, workflow_runs: [] }),
				JSON.stringify({ workflow_runs: [] }),
				JSON.stringify({ total_count: "0", workflow_runs: [] }),
				JSON.stringify({ total_count: 1, workflow_runs: [{ id: 5 }] }),
			]) {
				const res = await verifyCiForSha({
					repository: REPO,
					sha: SHA,
					token: "tok",
					fetchImpl: (async () => new Response(body, { status: 200 })) as typeof fetch,
				});
				expect(res.verified, body).toBe(false);
				expect(res, body).not.toHaveProperty("noQualifyingRun");
			}
		});

		it("fails closed on a truncated runs page even when it holds a candidate, green or not", async () => {
			const workflow_runs = [
				makeRun({ id: 900 }),
				...Array.from({ length: 19 }, (_, idx) => makeRun({ id: idx + 1, conclusion: "failure" })),
			];
			for (const [label, jobs] of [
				["green candidate", makeGreenJobs()],
				["failing candidate", makeGreenJobs([{ name: "static", conclusion: "failure" }])],
			] as const) {
				const calls: string[] = [];
				const fetchImpl = (async (url: string) => {
					calls.push(url);
					if (url.includes("/actions/workflows/ci.yml/runs")) {
						return new Response(JSON.stringify({ total_count: 21, workflow_runs }), { status: 200 });
					}
					return new Response(JSON.stringify(jobs), { status: 200 });
				}) as typeof fetch;
				const res = await verifyCiForSha({ repository: REPO, sha: SHA, token: "tok", fetchImpl });
				expect(res.verified, label).toBe(false);
				expect(res, label).not.toHaveProperty("noQualifyingRun");
				expect(calls, label).toHaveLength(1);
			}
		});

		it("fails closed on a candidate's jobs API error, bad JSON or truncated page, never masked by a later green run", async () => {
			const goodSecond = makeGreenJobs();
			const truncated = makeGreenJobs();
			const cases: Array<[string, () => Response]> = [
				["503", () => new Response("unavailable", { status: 503 })],
				["404", () => new Response("not found", { status: 404 })],
				["bad json", () => new Response("<html>", { status: 200 })],
				[
					"truncated",
					() =>
						new Response(JSON.stringify({ total_count: 140, jobs: truncated.jobs }), {
							status: 200,
						}),
				],
				[
					"mismatched",
					() =>
						new Response(JSON.stringify({ total_count: truncated.jobs.length + 3, jobs: truncated.jobs }), {
							status: 200,
						}),
				],
				["no jobs array", () => new Response(JSON.stringify({ total_count: 0 }), { status: 200 })],
				["no total_count", () => new Response(JSON.stringify({ jobs: truncated.jobs }), { status: 200 })],
				[
					"string total_count",
					() =>
						new Response(JSON.stringify({ total_count: String(truncated.jobs.length), jobs: truncated.jobs }), {
							status: 200,
						}),
				],
				[
					"job without status",
					() => {
						const jobs = [...truncated.jobs, { name: "e2e", conclusion: "success" }];
						return new Response(JSON.stringify({ total_count: jobs.length, jobs }), { status: 200 });
					},
				],
			];
			for (const [label, firstJobs] of cases) {
				const calls: string[] = [];
				const fetchImpl = (async (url: string) => {
					calls.push(url);
					if (url.includes("/actions/workflows/ci.yml/runs")) {
						return new Response(
							JSON.stringify({
								total_count: 2,
								workflow_runs: [
									makeRun({ id: 902, created_at: "2026-11-29T14:10:00Z" }),
									makeRun({ id: 901, created_at: "2026-11-29T14:05:00Z" }),
								],
							}),
							{ status: 200 },
						);
					}
					if (url.includes("/actions/runs/902/jobs")) return firstJobs();
					return new Response(JSON.stringify(goodSecond), { status: 200 });
				}) as typeof fetch;
				const res = await verifyCiForSha({ repository: REPO, sha: SHA, token: "tok", fetchImpl });
				expect(res.verified, label).toBe(false);
				expect(res, label).not.toHaveProperty("noQualifyingRun");
				expect(
					calls.some(url => url.includes("/actions/runs/901/jobs")),
					label,
				).toBe(false);
			}
		});
	});

	// Each case makes real git repositories (a commit is a git process or more): more than vitest's default 5 s on a busy machine.
	describe("release commits verified through their parent", { timeout: 60_000 }, () => {
		const roots: string[] = [];
		afterAll(() => {
			for (const root of roots) fs.rmSync(root, { recursive: true, force: true });
		});

		const PKG = {
			name: "momo",
			version: "0.7.0",

			scripts: { build: "electron-vite build", test: "vitest run" },
			dependencies: { yaml: "^2.8.0" },
		};

		/** A repository of its own (no global or system git config), committed to by `commit`. */
		function repo() {
			const dir = fs.mkdtempSync(path.join(os.tmpdir(), "release-ci-verify-"));
			roots.push(dir);
			const run = (...args: string[]) =>
				execFileSync("git", ["-C", dir, ...args], {
					encoding: "utf8",
					env: { ...process.env, GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1" },
				}).trim();
			run("init", "-q", "-b", "main");
			run("config", "user.name", "test");
			run("config", "user.email", "test@example.invalid");
			const commit = (files: Record<string, string | null>, message: string) => {
				for (const [file, text] of Object.entries(files)) {
					const at = path.join(dir, file);
					if (text === null) {
						fs.rmSync(at);
						continue;
					}
					fs.mkdirSync(path.dirname(at), { recursive: true });
					fs.writeFileSync(at, text);
				}
				run("add", "-A");
				run("commit", "-q", "--allow-empty", "-m", message);
				return run("rev-parse", "HEAD");
			};
			const git = (args: string[]) => run(...args);
			return { dir, run, commit, git };
		}

		const json = (value: unknown) => `${JSON.stringify(value, null, "\t")}\n`;
		const CHANGELOG = "# Changelog\n\n## [0.7.0] - 2026-12-01\n- fix\n";
		const RELEASED =
			"# Changelog\n\n## [0.8.0] - 2026-12-03\n- new\n<!-- en -->\n- new\n\n## [0.7.0] - 2026-12-01\n- fix\n";

		// Each repository's landing commit differs in content and message, so two made within the same second (or
		// under a fixed GIT_AUTHOR_DATE/GIT_COMMITTER_DATE) still have distinct SHAs.
		let landed = 0;

		/** The landing gate's commit, then on it the release commit `files` make. */
		function released(files: Record<string, string | null>) {
			const r = repo();
			landed += 1;
			const parent = r.commit(
				{
					"package.json": json(PKG),
					"CHANGELOG.md": CHANGELOG,
					"src/app.ts": `export const landing = ${landed};\n`,
					"Cargo.toml": "",
				},
				`feat: work ${landed}`,
			);
			const sha = r.commit(files, "release: v0.8.0");
			return { ...r, parent, sha };
		}

		const RELEASE = { "package.json": json({ ...PKG, version: "0.8.0" }), "CHANGELOG.md": RELEASED };

		/** The Actions API: a green full run for each commit in `green`, `jobsFor` overriding a commit's jobs. */
		function api(green: string[], jobsFor: Record<string, ReturnType<typeof makeGreenJobs>> = {}) {
			const calls: string[] = [];
			const ids = new Map(green.map((sha, at) => [sha, 500 + at]));
			const fetchImpl = (async (url: string) => {
				calls.push(url);
				if (url.includes("/actions/workflows/mac-main.yml/runs")) {
					return new Response(JSON.stringify({ total_count: 0, workflow_runs: [] }), { status: 200 });
				}
				const runs = /head_sha=([0-9a-f]{40})/.exec(url);
				if (runs?.[1]) {
					const id = ids.get(runs[1]);
					const workflow_runs = id ? [makeRun({ id, head_sha: runs[1] })] : [];
					return new Response(JSON.stringify({ total_count: workflow_runs.length, workflow_runs }), {
						status: 200,
					});
				}
				const jobs = /\/actions\/runs\/(\d+)\/jobs/.exec(url);
				const sha = [...ids].find(([, id]) => String(id) === jobs?.[1])?.[0];
				if (sha) return new Response(JSON.stringify(jobsFor[sha] ?? makeGreenJobs()), { status: 200 });
				return new Response("not found", { status: 404 });
			}) as typeof fetch;
			return { calls, fetchImpl };
		}

		it("keeps the exact-SHA path: the commit's own green run verifies it without looking at git", async () => {
			const { fetchImpl, calls } = api([SHA]);
			const git = () => {
				throw new Error("git must not run");
			};
			const res = await verifyReleaseCi({ repository: REPO, sha: SHA, token: "tok", fetchImpl, git });
			expect(res).toMatchObject({ verified: true, via: "exact", sha: SHA, runId: 500 });
			expect(calls).toHaveLength(2);
		});

		it("lets the parent's green run stand for a commit that changes only the version and CHANGELOG.md", async () => {
			const r = released(RELEASE);
			expect(releaseOnlyParent({ sha: r.sha, git: r.git })).toEqual({
				ok: true,
				parent: r.parent,
				files: ["CHANGELOG.md", "package.json"],
			});
			const { fetchImpl, calls } = api([r.parent]);
			const res = await verifyReleaseCi({ repository: REPO, sha: r.sha, token: "tok", fetchImpl, git: r.git });
			expect(res).toMatchObject({ verified: true, via: "parent", sha: r.parent, runId: 500 });
			// The exact SHA was asked first and had no run; then the parent's run and its jobs.
			expect(calls[0]).toContain(`head_sha=${r.sha}`);
			expect(calls[1]).toContain(`head_sha=${r.parent}`);
			expect(calls[2]).toContain("/actions/runs/500/jobs");
		});

		it("accepts either release file alone, and an empty release point commit", () => {
			for (const files of [
				{ "package.json": json({ ...PKG, version: "0.8.0" }) },
				{ "CHANGELOG.md": RELEASED },
				{},
			]) {
				const r = released(files);
				expect(releaseOnlyParent({ sha: r.sha, git: r.git }).ok, JSON.stringify(Object.keys(files))).toBe(true);
			}
		});

		it("works in prepare's two-commit shallow checkout, and fails closed in a one-commit one", () => {
			const r = released(RELEASE);
			for (const depth of [2, 1]) {
				const clone = fs.mkdtempSync(path.join(os.tmpdir(), "release-ci-verify-clone-"));
				roots.push(clone);
				execFileSync("git", ["clone", "-q", `--depth=${depth}`, `file://${r.dir}`, clone], {
					env: { ...process.env, GIT_CONFIG_GLOBAL: "/dev/null", GIT_CONFIG_NOSYSTEM: "1" },
				});
				const git = (args: string[]) => execFileSync("git", ["-C", clone, ...args], { encoding: "utf8" });
				expect(releaseOnlyParent({ sha: r.sha, git }).ok, `depth ${depth}`).toBe(depth === 2);
			}
		});

		it("fails closed when package.json changes anything besides its version", async () => {
			const changes = [
				{ ...PKG, version: "0.8.0", scripts: { ...PKG.scripts, test: "vitest run --bail" } },
				{ ...PKG, version: "0.8.0", dependencies: { yaml: "^2.9.0" } },
				{ ...PKG, version: "0.8.0", main: "./unexpected.js" },
				{ ...PKG, version: "0.8.0", engines: { node: ">=22" } },
				// The same keys in another order: `exports` conditions resolve in order.
				{ version: "0.8.0", name: "momo", main: PKG.main, dependencies: PKG.dependencies, scripts: PKG.scripts },
				{ ...PKG, version: 8 },
			];
			for (const pkg of changes) {
				const r = released({ "package.json": json(pkg), "CHANGELOG.md": RELEASED });
				expect(releaseOnlyParent({ sha: r.sha, git: r.git }).ok, JSON.stringify(pkg)).toBe(false);
				const { fetchImpl } = api([r.parent]);
				const res = await verifyReleaseCi({ repository: REPO, sha: r.sha, token: "tok", fetchImpl, git: r.git });
				expect(res.verified, JSON.stringify(pkg)).toBe(false);
			}
			for (const text of ["{ not json", "[]", "null"]) {
				const r = released({ "package.json": text });
				expect(releaseOnlyParent({ sha: r.sha, git: r.git }).ok, text).toBe(false);
			}
		});

		it("fails closed when the commit touches any third file, removed or renamed ones included", async () => {
			for (const extra of [
				{ "src/app.ts": "export const x = 1;\n" },
				{ "Cargo.toml": "[workspace]\n" },
				{ "bun.lock": "{}\n" },
				{ ".github/workflows/ci.yml": "name: ci\n" },
				{ "src/app.ts": null },
				{ "docs/CHANGELOG.md": "x\n" },
			]) {
				const r = released({ ...RELEASE, ...extra });
				const verdict = releaseOnlyParent({ sha: r.sha, git: r.git });
				expect(verdict.ok, JSON.stringify(extra)).toBe(false);
				const { fetchImpl } = api([r.parent]);
				const res = await verifyReleaseCi({ repository: REPO, sha: r.sha, token: "tok", fetchImpl, git: r.git });
				expect(res.verified, JSON.stringify(extra)).toBe(false);
			}
		});

		it("fails closed on a merge commit", async () => {
			const r = repo();
			r.commit({ "package.json": json(PKG), "CHANGELOG.md": CHANGELOG }, "base");
			r.run("checkout", "-q", "-b", "side");
			const side = r.commit({ "src/side.ts": "export {};\n" }, "side work");
			r.run("checkout", "-q", "main");
			const parent = r.commit(RELEASE, "release: v0.8.0 prep");
			r.run("merge", "-q", "--no-ff", "-m", "merge side", "side");
			const sha = r.run("rev-parse", "HEAD");
			expect(releaseOnlyParent({ sha, git: r.git })).toMatchObject({ ok: false });
			const { fetchImpl } = api([parent, side]);
			const res = await verifyReleaseCi({ repository: REPO, sha, token: "tok", fetchImpl, git: r.git });
			expect(res.verified).toBe(false);
		});

		it("fails closed when the parent's run lacks any required job or any job did not pass", async () => {
			const r = released(RELEASE);
			for (const required of REQUIRED_CI_JOBS) {
				const payload = makeGreenJobs();
				const jobs = payload.jobs.filter(job => job.name !== required);
				const { fetchImpl } = api([r.parent], { [r.parent]: { total_count: jobs.length, jobs } });
				const res = await verifyReleaseCi({ repository: REPO, sha: r.sha, token: "tok", fetchImpl, git: r.git });
				expect(res.verified, `missing ${required}`).toBe(false);
			}
			for (const name of REQUIRED_MAC_CI_JOBS) {
				for (const conclusion of ["skipped", "failure", "cancelled", "neutral"]) {
					const jobs = makeGreenJobs([{ name, conclusion }]);
					const { fetchImpl } = api([r.parent], { [r.parent]: jobs });
					const res = await verifyReleaseCi({ repository: REPO, sha: r.sha, token: "tok", fetchImpl, git: r.git });
					expect(res.verified, `${name} ${conclusion}`).toBe(false);
				}
			}
			// Only the parent's own run counts: a green run of another commit does not.
			const other = released(RELEASE);
			expect(other.parent).not.toBe(r.parent);
			expect(other.sha).not.toBe(r.sha);
			const { fetchImpl } = api([other.parent]);
			const res = await verifyReleaseCi({ repository: REPO, sha: r.sha, token: "tok", fetchImpl, git: r.git });
			expect(res.verified).toBe(false);
		});

		it("never asks the parent after the exact SHA's lookup failed: a transient error is not a missing run", async () => {
			const r = released(RELEASE);
			const healthy = api([r.parent]);
			// The parent's run is green with all required jobs. Only the exact SHA's request fails.
			const failures: Array<[string, () => Response | Promise<Response>]> = [
				["503", () => new Response("unavailable", { status: 503 })],
				["502", () => new Response("bad gateway", { status: 502 })],
				["bad json", () => new Response("not json", { status: 200 })],
				["malformed", () => new Response(JSON.stringify({ message: "oops" }), { status: 200 })],
				["truncated", () => new Response(JSON.stringify({ total_count: 40, workflow_runs: [] }), { status: 200 })],
				["no total_count", () => new Response(JSON.stringify({ workflow_runs: [] }), { status: 200 })],
				[
					"string total_count",
					() => new Response(JSON.stringify({ total_count: "0", workflow_runs: [] }), { status: 200 }),
				],
				[
					"malformed run",
					() =>
						new Response(
							JSON.stringify({
								total_count: 1,
								workflow_runs: [makeRun({ head_sha: r.sha, repository: null })],
							}),
							{ status: 200 },
						),
				],
				// One call in all: neither the listed run's jobs nor the parent are asked.
				[
					"truncated with a candidate",
					() =>
						new Response(
							JSON.stringify({ total_count: 21, workflow_runs: [makeRun({ id: 77, head_sha: r.sha })] }),
							{
								status: 200,
							},
						),
				],
				[
					"network",
					() => {
						throw new Error("ECONNRESET");
					},
				],
			];
			for (const [label, fail] of failures) {
				const calls: string[] = [];
				const fetchImpl = (async (url: string, init?: RequestInit) => {
					calls.push(url);
					if (url.includes(`head_sha=${r.sha}`)) return fail();
					return healthy.fetchImpl(url, init);
				}) as typeof fetch;
				const res = await verifyReleaseCi({ repository: REPO, sha: r.sha, token: "tok", fetchImpl, git: r.git });
				expect(res.verified, label).toBe(false);
				expect(calls, label).toHaveLength(1);
			}
			// The same parent run does stand for the commit once the exact SHA's lookup answers cleanly.
			const res = await verifyReleaseCi({
				repository: REPO,
				sha: r.sha,
				token: "tok",
				fetchImpl: healthy.fetchImpl,
				git: r.git,
			});
			expect(res).toMatchObject({ verified: true, via: "parent" });
		});

		it("never asks the parent after the exact SHA's run had a jobs API error or a truncated jobs page", async () => {
			const r = released(RELEASE);
			const healthy = api([r.parent]);
			const full = makeGreenJobs();
			const failures: Array<[string, () => Response]> = [
				["503", () => new Response("unavailable", { status: 503 })],
				["bad json", () => new Response("not json", { status: 200 })],
				["truncated", () => new Response(JSON.stringify({ total_count: 130, jobs: full.jobs }), { status: 200 })],
				["no total_count", () => new Response(JSON.stringify({ jobs: full.jobs }), { status: 200 })],
				[
					"string total_count",
					() =>
						new Response(JSON.stringify({ total_count: String(full.jobs.length), jobs: full.jobs }), {
							status: 200,
						}),
				],
				[
					"job without status",
					() => {
						const jobs = [...full.jobs, { name: "e2e", conclusion: "success" }];
						return new Response(JSON.stringify({ total_count: jobs.length, jobs }), { status: 200 });
					},
				],
			];
			for (const [label, fail] of failures) {
				const calls: string[] = [];
				const fetchImpl = (async (url: string, init?: RequestInit) => {
					calls.push(url);
					if (url.includes(`head_sha=${r.sha}`)) {
						return new Response(
							JSON.stringify({ total_count: 1, workflow_runs: [makeRun({ id: 77, head_sha: r.sha })] }),
							{ status: 200 },
						);
					}
					if (url.includes("/actions/runs/77/jobs")) return fail();
					return healthy.fetchImpl(url, init);
				}) as typeof fetch;
				const res = await verifyReleaseCi({ repository: REPO, sha: r.sha, token: "tok", fetchImpl, git: r.git });
				expect(res.verified, label).toBe(false);
				expect(
					calls.some(url => url.includes(`head_sha=${r.parent}`)),
					label,
				).toBe(false);
			}
			// A run that answered and fell short (a required job failed) is a clean "no": the parent may stand in.
			const shortRun = (async (url: string, init?: RequestInit) => {
				if (url.includes(`head_sha=${r.sha}`)) {
					return new Response(
						JSON.stringify({ total_count: 1, workflow_runs: [makeRun({ id: 77, head_sha: r.sha })] }),
						{ status: 200 },
					);
				}
				if (url.includes("/actions/runs/77/jobs")) {
					return new Response(JSON.stringify(makeGreenJobs([{ name: "static", conclusion: "failure" }])), {
						status: 200,
					});
				}
				return healthy.fetchImpl(url, init);
			}) as typeof fetch;
			const res = await verifyReleaseCi({
				repository: REPO,
				sha: r.sha,
				token: "tok",
				fetchImpl: shortRun,
				git: r.git,
			});
			expect(res).toMatchObject({ verified: true, via: "parent", sha: r.parent });
		});

		it("fails closed on API errors, network errors, git errors and bad input", async () => {
			const r = released(RELEASE);
			const http = (async () => new Response("rate limited", { status: 403 })) as typeof fetch;
			expect(
				(await verifyReleaseCi({ repository: REPO, sha: r.sha, token: "tok", fetchImpl: http, git: r.git }))
					.verified,
			).toBe(false);
			const down = (async () => {
				throw new Error("ECONNRESET");
			}) as typeof fetch;
			expect(
				(await verifyReleaseCi({ repository: REPO, sha: r.sha, token: "tok", fetchImpl: down, git: r.git }))
					.verified,
			).toBe(false);
			const { fetchImpl } = api([r.parent]);
			const broken = () => {
				throw new Error("fatal: bad object");
			};
			expect(
				(await verifyReleaseCi({ repository: REPO, sha: r.sha, token: "tok", fetchImpl, git: broken })).verified,
			).toBe(false);
			expect(releaseOnlyParent({ sha: "HEAD", git: r.git }).ok).toBe(false);
			expect(
				(await verifyReleaseCi({ repository: REPO, sha: r.sha, token: "", fetchImpl, git: r.git })).verified,
			).toBe(false);
			expect(
				(await verifyReleaseCi({ repository: "not a repo", sha: r.sha, token: "tok", fetchImpl, git: r.git }))
					.verified,
			).toBe(false);
		});
	});
});
