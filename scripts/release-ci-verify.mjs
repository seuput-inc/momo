#!/usr/bin/env node
/**
 * Fail-closed CI deduplication verifier for `.github/workflows/release.yml`.
 *
 * Queries GitHub Actions REST API for completed, successful `ci.yml` runs on the exact
 * `GITHUB_SHA` from `push` or `workflow_dispatch` events in the same repository, and
 * verifies that either:
 *   1. A single `ci.yml` run (e.g. `batch=true mac=true` dispatch) completed with zero
 *      failed/cancelled/incomplete jobs and all required core + macOS verification jobs succeeded, OR
 *   2. A `ci.yml` run completed cleanly with all required Linux + Windows jobs (`REQUIRED_CORE_CI_JOBS`)
 *      AND a completed, successful `mac-main.yml` push run on the exact same SHA completed cleanly with
 *      all required macOS jobs (`REQUIRED_MAC_CI_JOBS`) — matching how integration pushes split macOS into
 *      `mac-main.yml`.
 *
 * A release normally runs its checks on main. Reuse only evidence that already exists. Only an eligible
 * dispatch on dev for the exact SHA can also hand over binaries it built and tested (`CI_BUILDS`).
 * Without a qualifying exact run the commit's single parent may stand in for it, only when
 * the commit changes nothing the tests read except the release facts (`releaseOnlyParent`): its diff names
 * `package.json` and/or `CHANGELOG.md` alone, and `package.json` parses to the parent's object but for the
 * top-level `version` string. The parent's run(s) must then pass the same full verification.
 *
 * Only a clean answer may move on to another run or to the parent: the API answered, its payloads were well formed
 * and complete, and no run qualified (none listed, or a listed run's jobs fall short). Any git or JSON error,
 * non-200 HTTP response, network error, malformed payload or pagination truncation is no answer at all: it fails
 * closed (`false`) at once, never masked by another candidate or the parent, without failing `prepare`, so
 * `release.yml` safely falls back to running all verification jobs.
 *
 * Optional diagnostic: `node scripts/release-ci-verify.mjs --sha <commit>` describes reuse from a checkout.
 * A missing run is normal. Run `bun run check:contracts` locally before promotion.
 */
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import { fileURLToPath } from "node:url";

export const REQUIRED_CORE_CI_JOBS = Object.freeze([
	"static",
	"build",
	"build-windows",
	"check (renderer 1/2)",
	"check (renderer 2/2)",
	"tooling / bins-linux",
	...Array.from({ length: 6 }, (_, i) => `tooling / stock ${i + 1}/6`),
	"tooling / shard 1/2",
	"tooling / shard 2/2",
	"native (linux clippy)",
	"native (linux unit)",
	"native (linux integration)",
	"native (windows clippy)",
	"native (windows unit 1/2)",
	"native (windows unit 2/2)",
	"native (windows integration)",
]);

const MAC_SMOKE = "mac / mac-smoke";
export const REQUIRED_MAC_CI_JOBS = Object.freeze([
	MAC_SMOKE,
	"mac / native (macos arm64 clippy (tests))",
	"mac / native (macos arm64 clippy (targets))",
	"mac / native (macos arm64 unit (agentctl))",
	"mac / native (macos arm64 unit (remaining crates))",
	"mac / native (macos arm64 integration)",
]);

export const REQUIRED_CI_JOBS = Object.freeze([...REQUIRED_CORE_CI_JOBS, ...REQUIRED_MAC_CI_JOBS]);

/**
 * What a release takes from the commit's own `dev` dispatch instead of compiling it: the job that builds and stores it
 * there, its artifacts (`<name>-<sha>` plus the source digest for core builds), the `prepare` output naming the run,
 * and a label for diagnostics.
 */
export const CI_BUILDS = Object.freeze({
	windows: {
		job: "win-e2e / win-e2e (1)",
		artifacts: ["windows-core", "ai-memory-Windows"],
		output: "windows_run",
		name: "the Windows core and memory builds",
	},
	macMemory: {
		job: "mac / memory",
		artifacts: ["ai-memory-macOS"],
		output: "mac_memory_run",
		name: "the macOS memory build",
	},
	macCore: {
		job: MAC_SMOKE,
		artifacts: ["macos-core"],
		output: "mac_core_run",
		name: "the macOS core build",
	},
});

export const ALLOWED_RUN_EVENTS = Object.freeze(["push", "workflow_dispatch"]);

export const CI_WORKFLOW_PATH = ".github/workflows/ci.yml";
export const MAC_MAIN_WORKFLOW_PATH = ".github/workflows/mac-main.yml";

export const ALLOWED_OPTIONAL_JOB_CONCLUSIONS = Object.freeze(["success", "skipped", "neutral"]);

/** The only files a release commit may change for its parent's CI run to stand for it. */
export const RELEASE_ONLY_FILES = Object.freeze(["CHANGELOG.md", "package.json"]);

/** @typedef {keyof typeof CI_BUILDS} BuildKind */
/** @typedef {Partial<Record<`${BuildKind}RunId`, number> & Record<`${BuildKind}Reason`, string>>} BuildSources */

const MAX_JOBS_PER_PAGE = 100;
const DEFAULT_MAX_CANDIDATES = 5;
const REQUEST_TIMEOUT_MS = 15_000;
const SHA_RE = /^[0-9a-f]{40}$/i;
const REPO_RE = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/;

/** `value` is a count GitHub sends: a non-negative integer. */
function isCount(value) {
	return typeof value === "number" && Number.isInteger(value) && value >= 0;
}

/** `value` is a plain object (not `null`, not an array). */
function isObject(value) {
	return value !== null && typeof value === "object" && !Array.isArray(value);
}

/** `value` is `{ full_name: string }`, the repository shape the runs API sends. */
function isRepo(value) {
	return isObject(value) && typeof value.full_name === "string" && value.full_name !== "";
}

/**
 * Why a `workflow_runs` entry is not the shape the runs API sends, or `""` when it is. Every field the filter reads is
 * checked, so a run is never passed over for a field the API failed to send.
 */
function malformedRun(run) {
	if (!isObject(run)) return "not an object";
	if (typeof run.id !== "number" || !Number.isSafeInteger(run.id) || run.id <= 0) return "invalid id";
	for (const field of ["path", "event", "head_sha", "status", "created_at"]) {
		if (typeof run[field] !== "string" || run[field] === "") return `invalid ${field}`;
	}
	if (run.conclusion !== null && typeof run.conclusion !== "string") return "invalid conclusion";
	if (!isRepo(run.repository)) return "invalid repository";
	// GitHub sends `null` when the head repository is gone (a deleted fork): such a run is listed, never ours.
	if (run.head_repository !== null && !isRepo(run.head_repository)) return "invalid head_repository";
	return "";
}

/**
 * Check a runs response and pick its candidate workflow runs (newest first, up to `maxCandidates`).
 *
 * `ok: false` is no answer (bad structure, a malformed entry, or a page that does not hold every run `total_count`
 * counts): the caller fails closed instead of reading it as "no run", or acting on the runs it happened to see.
 *
 * @param {unknown} runsPayload
 * @param {{ sha: string; repository: string; maxCandidates?: number; workflowPath?: string; allowedEvents?: readonly string[] }} options
 * @returns {{ ok: true; pending: number[]; runs: Array<{ id: number; created_at: string; event: string; head_branch?: string; run_attempt?: number }> } | { ok: false; reason: string }}
 */
export function selectCandidateRuns(
	runsPayload,
	{
		sha,
		repository,
		maxCandidates = DEFAULT_MAX_CANDIDATES,
		workflowPath = CI_WORKFLOW_PATH,
		allowedEvents = ALLOWED_RUN_EVENTS,
	},
) {
	if (!SHA_RE.test(sha ?? "") || !REPO_RE.test(repository ?? "")) {
		return { ok: false, reason: "invalid sha or repository" };
	}
	if (!isObject(runsPayload)) return { ok: false, reason: "invalid runs payload" };
	const { total_count: total, workflow_runs: runs } =
		/** @type {{ total_count?: unknown; workflow_runs?: unknown }} */ (runsPayload);
	if (!isCount(total)) return { ok: false, reason: "invalid runs total_count" };
	if (!Array.isArray(runs)) return { ok: false, reason: "invalid workflow_runs array" };
	// Runs beyond this page may qualify, or outrank the ones seen: an unseen run is not an absent one.
	if (runs.length !== total) {
		return {
			ok: false,
			reason: `runs response truncated or mismatched (total_count=${total}, received=${runs.length})`,
		};
	}
	for (const [index, run] of runs.entries()) {
		const problem = malformedRun(run);
		if (problem) return { ok: false, reason: `malformed workflow run at index ${index}: ${problem}` };
	}

	const expectedRepo = repository.toLowerCase();
	const matching = runs.filter(
		run =>
			run.path === workflowPath &&
			run.head_sha === sha &&
			allowedEvents.includes(run.event) &&
			run.repository.full_name.toLowerCase() === expectedRepo &&
			run.head_repository?.full_name.toLowerCase() === expectedRepo,
	);
	const pending = matching
		.filter(
			run =>
				run.conclusion === null &&
				["queued", "in_progress", "waiting", "requested", "pending"].includes(run.status),
		)
		.map(run => run.id);
	const qualifying = matching.filter(run => run.status === "completed" && run.conclusion === "success");

	qualifying.sort((a, b) => {
		const aTime = Date.parse(a.created_at);
		const bTime = Date.parse(b.created_at);
		const safeATime = Number.isFinite(aTime) ? aTime : 0;
		const safeBTime = Number.isFinite(bTime) ? bTime : 0;
		if (safeBTime !== safeATime) return safeBTime - safeATime;
		return b.id - a.id;
	});

	return { ok: true, runs: qualifying.slice(0, maxCandidates), pending };
}

/**
 * Verify that a single workflow run's jobs response is complete (no pagination truncation),
 * every job completed with an explicitly allowed conclusion (`success`, `skipped`, or `neutral`),
 * and all `requiredJobs` completed with `conclusion === "success"`.
 *
 * `malformed: true` marks a payload that is no answer (bad structure, truncated or mismatched list): the caller fails
 * closed on it instead of trying another run. Without it, the run answered and does not qualify.
 *
 * @param {unknown} jobsPayload
 * @param {readonly string[]} [requiredJobs]
 * @returns {{ ok: true } | { ok: false; reason: string; malformed?: true }}
 */
export function verifyRunJobs(jobsPayload, requiredJobs = REQUIRED_CI_JOBS) {
	if (!jobsPayload || typeof jobsPayload !== "object") {
		return { ok: false, malformed: true, reason: "invalid jobs payload" };
	}
	const payload = /** @type {{ total_count?: unknown; jobs?: unknown }} */ (jobsPayload);
	if (!isCount(payload.total_count)) {
		return { ok: false, malformed: true, reason: "invalid jobs total_count" };
	}
	if (!Array.isArray(payload.jobs)) {
		return { ok: false, malformed: true, reason: "invalid jobs array" };
	}
	if (payload.total_count > MAX_JOBS_PER_PAGE || payload.jobs.length !== payload.total_count) {
		return {
			ok: false,
			malformed: true,
			reason: `jobs response truncated or mismatched (total_count=${payload.total_count}, received=${payload.jobs.length})`,
		};
	}

	// Every entry is checked before any is judged: a job the API sent half of is no answer, not an unfinished job.
	for (const [index, job] of payload.jobs.entries()) {
		if (
			!isObject(job) ||
			typeof job.name !== "string" ||
			job.name === "" ||
			typeof job.status !== "string" ||
			(job.conclusion !== null && typeof job.conclusion !== "string")
		) {
			return { ok: false, malformed: true, reason: `malformed job entry at index ${index}` };
		}
	}

	/** @type {Map<string, Array<{ status: string; conclusion: string }>>} */
	const byName = new Map();
	for (const job of /** @type {Array<{ name: string; status: string; conclusion: string | null }>} */ (payload.jobs)) {
		if (job.status !== "completed") {
			return { ok: false, reason: `job "${job.name}" is not completed (${job.status})` };
		}
		if (typeof job.conclusion !== "string" || !ALLOWED_OPTIONAL_JOB_CONCLUSIONS.includes(job.conclusion)) {
			return { ok: false, reason: `job "${job.name}" had disallowed conclusion "${String(job.conclusion)}"` };
		}
		const list = byName.get(job.name) ?? [];
		list.push({ status: job.status, conclusion: job.conclusion });
		byName.set(job.name, list);
	}

	for (const required of requiredJobs) {
		const entries = byName.get(required);
		if (!entries || entries.length === 0) {
			return { ok: false, reason: `missing required job "${required}"` };
		}
		if (!entries.every(entry => entry.status === "completed" && entry.conclusion === "success")) {
			const conclusions = entries.map(entry => String(entry.conclusion)).join(",");
			return { ok: false, reason: `required job "${required}" did not succeed (${conclusions})` };
		}
	}

	return { ok: true };
}

/**
 * Query GitHub Actions REST API for a green `mac-main.yml` push run on `sha` satisfying `REQUIRED_MAC_CI_JOBS`.
 * Strictly fail-closed: `noQualifyingRun` is set only when every API call answered cleanly.
 *
 * @param {{
 *   repository: string;
 *   sha: string;
 *   headers: Record<string, string>;
 *   fetchImpl: typeof fetch;
 *   apiBase: string;
 *   maxCandidates: number;
 * }} options
 * @returns {Promise<{ verified: true; runId: number } | { verified: false; reason: string; noQualifyingRun?: true }>}
 */
async function verifyMacMainForSha({ repository, sha, headers, fetchImpl, apiBase, maxCandidates }) {
	const runsUrl = `${apiBase}/repos/${repository}/actions/workflows/mac-main.yml/runs?head_sha=${encodeURIComponent(sha)}&status=completed&per_page=20`;
	const runsRes = await fetchImpl(runsUrl, { headers, signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS) });
	if (runsRes.status !== 200) {
		return { verified: false, reason: `mac-main.yml runs API returned HTTP ${runsRes.status}` };
	}
	const selected = selectCandidateRuns(await runsRes.json(), {
		sha,
		repository,
		maxCandidates,
		workflowPath: MAC_MAIN_WORKFLOW_PATH,
		allowedEvents: ["push"],
	});
	if (!selected.ok) return { verified: false, reason: `mac-main.yml runs API: ${selected.reason}` };
	if (selected.runs.length === 0) {
		return { verified: false, noQualifyingRun: true, reason: "no qualifying green mac-main.yml runs for this SHA" };
	}
	let lastReason = "no mac-main.yml candidate run satisfied all required macOS jobs";
	for (const run of selected.runs) {
		const jobsUrl = `${apiBase}/repos/${repository}/actions/runs/${run.id}/jobs?per_page=${MAX_JOBS_PER_PAGE}`;
		const jobsRes = await fetchImpl(jobsUrl, { headers, signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS) });
		if (jobsRes.status !== 200) {
			return { verified: false, reason: `jobs API for mac-main.yml run ${run.id} returned HTTP ${jobsRes.status}` };
		}
		const verdict = verifyRunJobs(await jobsRes.json(), REQUIRED_MAC_CI_JOBS);
		if (verdict.ok) return { verified: true, runId: run.id };
		if (verdict.malformed) return { verified: false, reason: `mac-main.yml run ${run.id}: ${verdict.reason}` };
		lastReason = `mac-main.yml run ${run.id}: ${verdict.reason}`;
	}
	return { verified: false, noQualifyingRun: true, reason: lastReason };
}

/**
 * Why `run` cannot hand `build` to the release, or `""` when it can. Only a dispatch on `dev`, which the integration
 * owner alone pushes, supplies bytes, and only when that one run is green for every required job and the build's own
 * job, and still stores the build. The install and memory actions upload in the first attempt alone, so after a rerun
 * the build's job must also have passed in the first attempt: a later pass may have tested a restored cache instead.
 * Rerunning other jobs keeps the reuse (v0.18.37 rebuilt for 6 minutes beside a tested build). Throws when a lookup
 * gives no answer.
 *
 * @returns {Promise<string>}
 */
async function reuseProblem(run, build, { sha, readRun }) {
	if (run.event !== "workflow_dispatch" || run.head_branch !== "dev") {
		return `run ${run.id} is a ${run.event} on ${run.head_branch || "an unnamed branch"}, not a dispatch on dev`;
	}
	const jobs = await readRun(run, `jobs?per_page=${MAX_JOBS_PER_PAGE}`);
	const green = verifyRunJobs(jobs, [...REQUIRED_CI_JOBS, build.job]);
	if (!green.ok) return `run ${run.id}: ${green.reason}`;
	if (run.run_attempt !== 1) {
		// Other jobs may have failed in that attempt, so only this one is judged.
		const first = listOf(await readRun(run, `attempts/1/jobs?per_page=${MAX_JOBS_PER_PAGE}`), "jobs").filter(
			job => isObject(job) && job.name === build.job,
		);
		if (first.length !== 1 || first[0].conclusion !== "success") {
			return `run ${run.id}: "${build.job}" did not pass in the first attempt, whose build is the stored one`;
		}
	}
	const kept = listOf(await readRun(run, "artifacts?per_page=100"), "artifacts").filter(
		artifact => isObject(artifact) && typeof artifact.name === "string" && artifact.expired === false,
	);
	// Only the target runner can compute its native digest. Require a complete one here and download
	// by the exact locally computed name there, then verify the build record and both binaries.
	const missing = build.artifacts.filter(name => {
		const prefix = `${name}-${sha}`;
		return !kept.some(({ name: artifact }) =>
			name.endsWith("-core")
				? artifact.startsWith(`${prefix}-`) && /^[a-f0-9]{64}$/.test(artifact.slice(prefix.length + 1))
				: artifact === prefix,
		);
	});
	return missing.length === 0
		? ""
		: `run ${run.id} holds no unexpired ${missing.join(" or ")} artifact for this commit`;
}

/** The array `payload[key]`, or an empty one. */
function listOf(payload, key) {
	return isObject(payload) && Array.isArray(payload[key]) ? payload[key] : [];
}

/**
 * For each of `CI_BUILDS`, the newest of `runs` the release can take it from (`<kind>RunId`), else why each cannot
 * (`<kind>Reason`). `runs[0]` is already verified, and its verdict stands whatever is found here: a failed lookup costs
 * the reuse.
 *
 * @returns {Promise<BuildSources>}
 */
async function buildSources(runs, api) {
	/** @type {Record<string, number | string>} */
	const sources = {};
	for (const [kind, build] of Object.entries(CI_BUILDS)) {
		const reasons = [];
		for (const run of runs) {
			let problem;
			try {
				problem = await reuseProblem(run, build, api);
			} catch (error) {
				problem = `run ${run.id}: ${error instanceof Error ? error.message : String(error)}`;
			}
			if (!problem) {
				sources[`${kind}RunId`] = run.id;
				break;
			}
			reasons.push(problem);
		}
		if (!sources[`${kind}RunId`]) sources[`${kind}Reason`] = reasons.join("; ");
	}
	return sources;
}

/** No run supplies any of `CI_BUILDS`, for one `reason`. @returns {BuildSources} */
function noBuildSource(reason) {
	return Object.fromEntries(Object.keys(CI_BUILDS).map(kind => [`${kind}Reason`, reason]));
}

/**
 * Query GitHub Actions REST API to check if an exact-SHA green `ci.yml` run (or a green `ci.yml` + `mac-main.yml`
 * push pair on the same SHA) already verified all required jobs. Strictly fail-closed: never throws.
 *
 * `noQualifyingRun: true` is set only when every request answered cleanly and no run qualified; every other
 * `verified: false` (input, HTTP, network, JSON, payload shape, truncation) is an error the caller must not look past.
 *
 * @param {{
 *   repository: string;
 *   sha: string;
 *   token: string;
 *   fetchImpl?: typeof fetch;
 *   apiBase?: string;
 *   maxCandidates?: number;
 *   includePending?: boolean;
 *   recheckIds?: number[];
 * }} options
 * @returns {Promise<{ verified: true; runId: number; macRunId?: number; reason: string } & BuildSources | { verified: false; reason: string; noQualifyingRun?: true; pending?: number[] }>}
 */
export async function verifyCiForSha({
	repository,
	sha,
	token,
	fetchImpl = fetch,
	apiBase = "https://api.github.com",
	maxCandidates = DEFAULT_MAX_CANDIDATES,
	includePending = false,
	recheckIds,
}) {
	try {
		if (!REPO_RE.test(repository ?? "")) {
			return { verified: false, reason: "invalid or missing GITHUB_REPOSITORY" };
		}
		if (!SHA_RE.test(sha ?? "")) {
			return { verified: false, reason: "invalid or missing GITHUB_SHA" };
		}
		if (!token) {
			return { verified: false, reason: "missing GH_TOKEN" };
		}

		const headers = {
			Authorization: `Bearer ${token}`,
			Accept: "application/vnd.github+json",
			"X-GitHub-Api-Version": "2022-11-28",
			"User-Agent": "momo-release-ci-verify",
		};

		const status = includePending ? "" : "&status=completed";
		const runsUrl = `${apiBase}/repos/${repository}/actions/workflows/ci.yml/runs?head_sha=${encodeURIComponent(sha)}${status}&per_page=20`;
		const runsRes = await fetchImpl(runsUrl, { headers, signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS) });
		if (runsRes.status !== 200) {
			return { verified: false, reason: `workflow runs API returned HTTP ${runsRes.status}` };
		}
		const selected = selectCandidateRuns(await runsRes.json(), { sha, repository, maxCandidates });
		if (!selected.ok) return { verified: false, reason: `workflow runs API: ${selected.reason}` };
		const candidates = recheckIds ? selected.runs.filter(run => recheckIds.includes(run.id)) : selected.runs;

		let lastReason = "no qualifying green ci.yml runs for this SHA";
		/** @type {number | null} */
		let coreOnlyRunId = null;
		for (const [index, run] of candidates.entries()) {
			const jobsUrl = `${apiBase}/repos/${repository}/actions/runs/${run.id}/jobs?per_page=${MAX_JOBS_PER_PAGE}`;
			const jobsRes = await fetchImpl(jobsUrl, { headers, signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS) });
			if (jobsRes.status !== 200) {
				return { verified: false, reason: `jobs API for run ${run.id} returned HTTP ${jobsRes.status}` };
			}
			const jobsPayload = await jobsRes.json();
			const verdict = verifyRunJobs(jobsPayload, REQUIRED_CI_JOBS);
			if (verdict.ok) {
				// A run that cannot supply a build still permits ordinary CI deduplication.
				// An older green run may hold the build a newer one, say without `win_e2e`, does not.
				/** @type {Map<string, Promise<unknown>>} each lookup once, whichever builds ask for it */
				const asked = new Map([[jobsUrl, Promise.resolve(jobsPayload)]]);
				const ask = async (url, what) => {
					const res = await fetchImpl(url, { headers, signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS) });
					if (res.status !== 200) throw new Error(`${what.split("?")[0]} API returned HTTP ${res.status}`);
					return res.json();
				};
				const readRun = (of, what) => {
					const url = `${apiBase}/repos/${repository}/actions/runs/${of.id}/${what}`;
					const answer = asked.get(url) ?? ask(url, what);
					asked.set(url, answer);
					return answer;
				};
				return {
					verified: true,
					runId: run.id,
					...(recheckIds
						? noBuildSource("the recheck verifies jobs only")
						: await buildSources(candidates.slice(index), { sha, readRun })),
					reason: `verified all ${REQUIRED_CI_JOBS.length} required jobs in ci.yml run ${run.id}`,
				};
			}
			if (verdict.malformed) return { verified: false, reason: `run ${run.id}: ${verdict.reason}` };
			if (coreOnlyRunId === null && verifyRunJobs(jobsPayload, REQUIRED_CORE_CI_JOBS).ok) {
				coreOnlyRunId = run.id;
			}
			lastReason = `run ${run.id}: ${verdict.reason}`;
		}

		// Dev and candidate pushes run Linux+Windows checks in `ci.yml` and macOS checks in `mac-main.yml`.
		// When a clean `ci.yml` run verified all Linux+Windows jobs, accept a matching clean `mac-main.yml` run on the same SHA.
		if (coreOnlyRunId !== null) {
			const mac = await verifyMacMainForSha({ repository, sha, headers, fetchImpl, apiBase, maxCandidates });
			if (mac.verified) {
				return {
					verified: true,
					runId: coreOnlyRunId,
					macRunId: mac.runId,
					...noBuildSource(`run ${coreOnlyRunId} is not one dispatch holding every job`),
					reason: `verified ${REQUIRED_CORE_CI_JOBS.length} core jobs in ci.yml run ${coreOnlyRunId} and ${REQUIRED_MAC_CI_JOBS.length} macOS jobs in mac-main.yml run ${mac.runId}`,
				};
			}
			if (!mac.noQualifyingRun) return { verified: false, reason: mac.reason };
			lastReason = `${lastReason}; ${mac.reason}`;
		}

		return { verified: false, noQualifyingRun: true, reason: lastReason, pending: selected.pending };
	} catch (error) {
		const message = error instanceof Error ? error.message : String(error);
		return { verified: false, reason: `API verification error (${message})` };
	}
}

/** `git` in the current checkout: its stdout, throwing on a non-zero exit. */
function runGit(args) {
	return execFileSync("git", args, {
		encoding: "utf8",
		maxBuffer: 64 << 20,
		stdio: ["ignore", "pipe", "pipe"],
	});
}

/** `text` parsed as a JSON object (not an array or a scalar), else `null`. */
function parseObject(text) {
	try {
		const value = JSON.parse(text);
		return value !== null && typeof value === "object" && !Array.isArray(value) ? value : null;
	} catch {
		return null;
	}
}

/**
 * The single parent of release commit `sha` when that parent's CI run may stand for it: `sha` has exactly one parent,
 * the diff between them names only `RELEASE_ONLY_FILES`, and `package.json` on both sides parses to an object whose
 * top-level `version` is a string and which, without `version`, serializes identically (key order included: `exports`
 * conditions resolve in order). Never throws: any git or parse failure is a refusal.
 *
 * @param {{ sha: string; git?: (args: string[]) => string }} options
 * @returns {{ ok: true; parent: string; files: string[] } | { ok: false; reason: string; error?: true }}
 */
export function releaseOnlyParent({ sha, git = runGit }) {
	try {
		if (!SHA_RE.test(sha ?? "")) return { ok: false, reason: "invalid or missing GITHUB_SHA" };
		const line = git(["rev-list", "--parents", "-n", "1", sha]).trim().split(/\s+/);
		if (line[0]?.toLowerCase() !== sha.toLowerCase() || !line.every(id => SHA_RE.test(id))) {
			return { ok: false, error: true, reason: "invalid git parent list" };
		}
		if (line.length !== 2) {
			return { ok: false, reason: `${sha} is not a commit with exactly one parent (${line.length - 1} listed)` };
		}
		const parent = /** @type {string} */ (line[1]);
		const files = git(["diff", "--name-only", "--no-renames", "-z", parent, sha, "--"])
			.split("\0")
			.filter(file => file !== "");
		const other = files.filter(file => !RELEASE_ONLY_FILES.includes(file));
		if (other.length > 0) {
			return {
				ok: false,
				reason: `the commit changes more than the release files (${other.slice(0, 5).join(", ")})`,
			};
		}
		if (files.includes("package.json")) {
			const before = parseObject(git(["cat-file", "blob", `${parent}:package.json`]));
			const after = parseObject(git(["cat-file", "blob", `${sha}:package.json`]));
			if (!before || !after)
				return { ok: false, error: true, reason: "package.json is not a JSON object on both sides" };
			if (typeof before.version !== "string" || typeof after.version !== "string") {
				return { ok: false, reason: "package.json has no string version on both sides" };
			}
			const { version: _before, ...restBefore } = before;
			const { version: _after, ...restAfter } = after;
			if (JSON.stringify(restBefore) !== JSON.stringify(restAfter)) {
				return { ok: false, reason: "package.json changes more than its version" };
			}
		}
		return { ok: true, parent, files };
	} catch (error) {
		const message = error instanceof Error ? error.message.split("\n")[0] : String(error);
		return { ok: false, error: true, reason: `git check failed (${message})` };
	}
}

/**
 * The release gate's verdict: the exact SHA's green `ci.yml` run, else (release commits) its parent's, under
 * `releaseOnlyParent`. The parent is asked only when the exact SHA's lookup answered cleanly with no qualifying run
 * (`noQualifyingRun`); an API or payload error fails closed there. Strictly fail-closed: never throws.
 *
 * @param {Parameters<typeof verifyCiForSha>[0] & { git?: (args: string[]) => string }} options
 * @returns {Promise<{ verified: true; runId: number; sha: string; via: "exact" | "parent"; reason: string } & BuildSources | { verified: false; reason: string; pending?: number[] }>}
 */
export async function verifyReleaseCi({ git = runGit, includePending = false, ...options }) {
	try {
		// Only prepare needs the unfinished IDs. Never collect them from the parent or pass them on after an error.
		const exact = await verifyCiForSha({ ...options, includePending });
		if (exact.verified) return { ...exact, sha: options.sha, via: "exact" };
		if (!exact.noQualifyingRun) return { verified: false, reason: exact.reason };
		const release = releaseOnlyParent({ sha: options.sha, git });
		if (!release.ok) {
			return {
				verified: false,
				reason: `${exact.reason}; parent not eligible: ${release.reason}`,
				pending: release.error ? undefined : exact.pending,
			};
		}
		const parent = await verifyCiForSha({ ...options, sha: release.parent });
		if (!parent.verified) {
			return {
				verified: false,
				reason: `${exact.reason}; parent ${release.parent}: ${parent.reason}`,
				pending: parent.noQualifyingRun ? exact.pending : undefined,
			};
		}
		return {
			verified: true,
			runId: parent.runId,
			...noBuildSource(`the green run is the parent's (${release.parent}), not this commit's own`),
			sha: release.parent,
			via: "parent",
			reason: `${parent.reason} on parent ${release.parent}; the commit changes only ${release.files.join(", ") || "nothing"}`,
		};
	} catch (error) {
		const message = error instanceof Error ? error.message : String(error);
		return { verified: false, reason: `verification error (${message})` };
	}
}

/** The release owns every check for which it has no verified prior result.
 * @param {string} sha
 * @param {Awaited<ReturnType<typeof verifyReleaseCi>>} result
 */
export function reusePlan(sha, result) {
	if (!result.verified) return [`Running all release.yml verification jobs for ${sha} (${result.reason}).`];
	const which = result.via === "exact" ? sha : `parent ${result.sha} of ${sha}`;
	return [
		`ci.yml run ${result.runId} verified all ${REQUIRED_CI_JOBS.length} required jobs for ${which} (${result.reason}).`,
		...Object.entries(CI_BUILDS).map(([kind, build]) => {
			const run = result[`${kind}RunId`];
			return run
				? `Can reuse ${build.name} from run ${run}.`
				: `Use main's cache or build ${build.name} (${result[`${kind}Reason`]}).`;
		}),
	];
}

async function describeReuse(commit) {
	const run = (command, args) => execFileSync(command, args, { encoding: "utf8" }).trim();
	const sha = run("git", ["rev-parse", "--verify", `${commit}^{commit}`]);
	const repository = run("gh", ["repo", "view", "--json", "nameWithOwner", "--jq", ".nameWithOwner"]);
	const result = await verifyReleaseCi({ repository, sha, token: run("gh", ["auth", "token"]) });
	console.log(reusePlan(sha, result).join("\n"));
}

async function main() {
	let resultFile = "";
	let viaFile = "";
	let localSha = "";
	for (let i = 2; i < process.argv.length; i++) {
		if (process.argv[i] === "--result-file" && process.argv[i + 1]) {
			resultFile = process.argv[i + 1];
			i++;
		} else if (process.argv[i] === "--via-file" && process.argv[i + 1]) {
			viaFile = process.argv[i + 1];
			i++;
		} else if (process.argv[i] === "--sha" && process.argv[i + 1]) {
			localSha = process.argv[i + 1];
			i++;
		}
	}
	if (localSha) return describeReuse(localSha);

	const repository = process.env.GITHUB_REPOSITORY ?? "";
	const sha = process.env.GITHUB_SHA ?? "";
	const token = process.env.GH_TOKEN ?? "";

	if (process.argv.includes("--recheck")) {
		const pending = process.env.PENDING_CI ?? "";
		if (!/^[1-9]\d*(,[1-9]\d*)*$/.test(pending)) return;
		const recheckIds = pending.split(",").map(Number);
		const result = await verifyCiForSha({ repository, sha, token, recheckIds });
		if (result.verified && process.env.GITHUB_OUTPUT) fs.appendFileSync(process.env.GITHUB_OUTPUT, "verified=true\n");
		console.log(`::notice::CI recheck for ${sha}: ${result.reason}.`);
		return;
	}

	const result = await verifyReleaseCi({ repository, sha, token, includePending: true });
	const value = result.verified ? "true" : "false";
	if (resultFile) {
		fs.writeFileSync(resultFile, `${value}\n`, "utf8");
	}
	// Which run stood for the commit: `release.yml` reruns the release-file readers only for a parent's run.
	if (viaFile) {
		fs.writeFileSync(viaFile, `${result.verified ? result.via : ""}\n`, "utf8");
	}
	if (result.verified) {
		for (const [kind, build] of Object.entries(CI_BUILDS)) {
			const run = result[`${kind}RunId`];
			if (result.via === "exact" && run && process.env.GITHUB_OUTPUT) {
				fs.appendFileSync(process.env.GITHUB_OUTPUT, `${build.output}=${run}\n`);
			}
		}
	}
	if (!result.verified && result.pending?.length && process.env.GITHUB_OUTPUT) {
		fs.appendFileSync(process.env.GITHUB_OUTPUT, `pending_ci=${result.pending.join(",")}\n`);
		console.log(`::notice::Will recheck pending CI for ${sha} once after mac-main cleanup.`);
		return;
	}
	for (const line of reusePlan(sha || "<unknown>", result)) console.log(`::notice::${line}`);
}

if (process.argv[1] && fileURLToPath(import.meta.url) === fs.realpathSync(process.argv[1])) {
	main().catch(error => {
		const message = error instanceof Error ? error.message : String(error);
		if (process.argv.includes("--sha")) {
			console.error(`release-ci-verify: ${message}`);
			process.exitCode = 2;
			return;
		}
		console.log(`::warning::ci.yml verification failed closed (${message}); running all release.yml jobs.`);
	});
}
