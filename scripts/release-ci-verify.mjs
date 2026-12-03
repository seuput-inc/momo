#!/usr/bin/env node
/**
 * Fail-closed CI deduplication verifier for `.github/workflows/release.yml`.
 *
 * Queries GitHub Actions REST API for completed, successful `ci.yml` runs on the exact
 * `GITHUB_SHA` from `push` or `workflow_dispatch` events in the same repository, and
 * verifies that a single run completed with zero failed/cancelled/incomplete jobs and
 * all 12 required verification jobs succeeded (never skipped/neutral).
 *
 * A release commit (`release: vX.Y.Z`) is never that run's commit: it is pushed on top of the commit the landing
 * gate checked. So when the exact SHA has no such run, the commit's single parent may stand in for it, only when
 * the commit changes nothing the tests read except the release facts (`releaseOnlyParent`): its diff names
 * `package.json` and/or `CHANGELOG.md` alone, and `package.json` parses to the parent's object but for the
 * top-level `version` string. The parent's run must then pass the same 12-job check.
 *
 * Only a clean answer may move on to another run or to the parent: the API answered, its payloads were well formed
 * and complete, and no run qualified (none listed, or a listed run's jobs fall short). Any git or JSON error,
 * non-200 HTTP response, network error, malformed payload or pagination truncation is no answer at all: it fails
 * closed (`false`) at once, never masked by another candidate or the parent, without failing `prepare`, so
 * `release.yml` safely falls back to running all 12 verification jobs.
 */
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import { fileURLToPath } from "node:url";

export const REQUIRED_CI_JOBS = Object.freeze([
	"static",
	"check (node 1/2)",
	"check (node 2/2)",
	"check (renderer 1/2)",
	"check (renderer 2/2)",
	"win-platform (1/3)",
	"win-platform (2/3)",
	"win-platform (3/3)",
	"native (linux)",
	"native (windows)",
	"mac / native (macos arm64)",
	"mac / mac-native",
]);

export const ALLOWED_RUN_EVENTS = Object.freeze(["push", "workflow_dispatch"]);

export const CI_WORKFLOW_PATH = ".github/workflows/ci.yml";

export const ALLOWED_OPTIONAL_JOB_CONCLUSIONS = Object.freeze(["success", "skipped", "neutral"]);

/** The only files a release commit may change for its parent's CI run to stand for it. */
export const RELEASE_ONLY_FILES = Object.freeze(["CHANGELOG.md", "package.json"]);

const MAX_JOBS_PER_PAGE = 100;
const DEFAULT_MAX_CANDIDATES = 5;
const REQUEST_TIMEOUT_MS = 15_000;
const SHA_RE = /^[0-9a-f]{40}$/i;
const REPO_RE = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/;

/**
 * Filter and order candidate `ci.yml` workflow runs (newest first, up to `maxCandidates`).
 *
 * @param {unknown} runsPayload
 * @param {{ sha: string; repository: string; maxCandidates?: number }} options
 * @returns {Array<{ id: number; created_at?: string }>}
 */
export function selectCandidateRuns(runsPayload, { sha, repository, maxCandidates = DEFAULT_MAX_CANDIDATES }) {
	if (!SHA_RE.test(sha) || !REPO_RE.test(repository)) return [];
	if (!runsPayload || typeof runsPayload !== "object") return [];
	const runs = /** @type {{ workflow_runs?: unknown }} */ (runsPayload).workflow_runs;
	if (!Array.isArray(runs)) return [];

	const expectedRepo = repository.toLowerCase();
	const qualifying = [];
	for (const run of runs) {
		if (!run || typeof run !== "object") continue;
		const id = run.id;
		if (typeof id !== "number" || !Number.isSafeInteger(id) || id <= 0) continue;
		if (run.path !== CI_WORKFLOW_PATH) continue;
		if (run.head_sha !== sha) continue;
		if (run.status !== "completed") continue;
		if (run.conclusion !== "success") continue;
		if (!ALLOWED_RUN_EVENTS.includes(run.event)) continue;
		const repoFullName = run.repository?.full_name;
		const headRepoFullName = run.head_repository?.full_name;
		if (typeof repoFullName !== "string" || repoFullName.toLowerCase() !== expectedRepo) continue;
		if (typeof headRepoFullName !== "string" || headRepoFullName.toLowerCase() !== expectedRepo) continue;
		qualifying.push(run);
	}

	qualifying.sort((a, b) => {
		const aTime = typeof a.created_at === "string" ? Date.parse(a.created_at) : 0;
		const bTime = typeof b.created_at === "string" ? Date.parse(b.created_at) : 0;
		const safeATime = Number.isFinite(aTime) ? aTime : 0;
		const safeBTime = Number.isFinite(bTime) ? bTime : 0;
		if (safeBTime !== safeATime) return safeBTime - safeATime;
		return b.id - a.id;
	});

	return qualifying.slice(0, maxCandidates);
}

/**
 * Verify that a single `ci.yml` run's jobs response is complete (no pagination truncation),
 * every job completed with an explicitly allowed conclusion (`success`, `skipped`, or `neutral`),
 * and all 12 required jobs completed with `conclusion === "success"`.
 *
 * `malformed: true` marks a payload that is no answer (bad structure, truncated or mismatched list): the caller fails
 * closed on it instead of trying another run. Without it, the run answered and does not qualify.
 *
 * @param {unknown} jobsPayload
 * @returns {{ ok: true } | { ok: false; reason: string; malformed?: true }}
 */
export function verifyRunJobs(jobsPayload) {
	if (!jobsPayload || typeof jobsPayload !== "object") {
		return { ok: false, malformed: true, reason: "invalid jobs payload" };
	}
	const payload = /** @type {{ total_count?: unknown; jobs?: unknown }} */ (jobsPayload);
	if (typeof payload.total_count !== "number" || !Number.isInteger(payload.total_count) || payload.total_count < 0) {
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

	/** @type {Map<string, Array<{ status: unknown; conclusion: unknown }>>} */
	const byName = new Map();
	for (const job of payload.jobs) {
		if (!job || typeof job !== "object") {
			return { ok: false, malformed: true, reason: "malformed job entry" };
		}
		if (job.status !== "completed") {
			return {
				ok: false,
				reason: `job "${String(job.name ?? "unknown")}" is not completed (${String(job.status)})`,
			};
		}
		if (typeof job.conclusion !== "string" || !ALLOWED_OPTIONAL_JOB_CONCLUSIONS.includes(job.conclusion)) {
			return {
				ok: false,
				reason: `job "${String(job.name ?? "unknown")}" had disallowed conclusion "${String(job.conclusion)}"`,
			};
		}
		if (typeof job.name === "string") {
			const list = byName.get(job.name) ?? [];
			list.push({ status: job.status, conclusion: job.conclusion });
			byName.set(job.name, list);
		}
	}

	for (const required of REQUIRED_CI_JOBS) {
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
 * Query GitHub Actions REST API to check if an exact-SHA green `ci.yml` run already
 * verified all 12 required jobs. Strictly fail-closed: never throws.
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
 * }} options
 * @returns {Promise<{ verified: true; runId: number; reason: string } | { verified: false; reason: string; noQualifyingRun?: true }>}
 */
export async function verifyCiForSha({
	repository,
	sha,
	token,
	fetchImpl = fetch,
	apiBase = "https://api.github.com",
	maxCandidates = DEFAULT_MAX_CANDIDATES,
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

		const runsUrl = `${apiBase}/repos/${repository}/actions/workflows/ci.yml/runs?head_sha=${encodeURIComponent(sha)}&status=completed&per_page=20`;
		const runsRes = await fetchImpl(runsUrl, { headers, signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS) });
		if (runsRes.status !== 200) {
			return { verified: false, reason: `workflow runs API returned HTTP ${runsRes.status}` };
		}
		const runsPayload = await runsRes.json();
		const listed = /** @type {{ workflow_runs?: unknown; total_count?: unknown } | null} */ (runsPayload);
		if (!listed || typeof listed !== "object" || !Array.isArray(listed.workflow_runs)) {
			return { verified: false, reason: "workflow runs API returned a malformed payload" };
		}
		const candidates = selectCandidateRuns(runsPayload, { sha, repository, maxCandidates });
		if (candidates.length === 0) {
			// Runs beyond this page may qualify: an unseen run is not an absent one.
			if (typeof listed.total_count === "number" && listed.total_count > listed.workflow_runs.length) {
				return {
					verified: false,
					reason: `workflow runs response truncated (total_count=${listed.total_count}, received=${listed.workflow_runs.length})`,
				};
			}
			return { verified: false, noQualifyingRun: true, reason: "no qualifying green ci.yml runs for this SHA" };
		}

		let lastReason = "no candidate run satisfied all required jobs";
		for (const run of candidates) {
			const jobsUrl = `${apiBase}/repos/${repository}/actions/runs/${run.id}/jobs?per_page=${MAX_JOBS_PER_PAGE}`;
			const jobsRes = await fetchImpl(jobsUrl, { headers, signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS) });
			if (jobsRes.status !== 200) {
				return { verified: false, reason: `jobs API for run ${run.id} returned HTTP ${jobsRes.status}` };
			}
			const jobsPayload = await jobsRes.json();
			const verdict = verifyRunJobs(jobsPayload);
			if (verdict.ok) {
				return {
					verified: true,
					runId: run.id,
					reason: `verified all ${REQUIRED_CI_JOBS.length} required jobs in ci.yml run ${run.id}`,
				};
			}
			if (verdict.malformed) return { verified: false, reason: `run ${run.id}: ${verdict.reason}` };
			lastReason = `run ${run.id}: ${verdict.reason}`;
		}

		return { verified: false, noQualifyingRun: true, reason: lastReason };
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
 * @returns {{ ok: true; parent: string; files: string[] } | { ok: false; reason: string }}
 */
export function releaseOnlyParent({ sha, git = runGit }) {
	try {
		if (!SHA_RE.test(sha ?? "")) return { ok: false, reason: "invalid or missing GITHUB_SHA" };
		const line = git(["rev-list", "--parents", "-n", "1", sha]).trim().split(/\s+/);
		if (line.length !== 2 || line[0]?.toLowerCase() !== sha.toLowerCase() || !SHA_RE.test(line[1] ?? "")) {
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
			if (!before || !after) return { ok: false, reason: "package.json is not a JSON object on both sides" };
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
		return { ok: false, reason: `git check failed (${message})` };
	}
}

/**
 * The release gate's verdict: the exact SHA's green `ci.yml` run, else (release commits) its parent's, under
 * `releaseOnlyParent`. The parent is asked only when the exact SHA's lookup answered cleanly with no qualifying run
 * (`noQualifyingRun`); an API or payload error fails closed there. Strictly fail-closed: never throws.
 *
 * @param {Parameters<typeof verifyCiForSha>[0] & { git?: (args: string[]) => string }} options
 * @returns {Promise<{ verified: true; runId: number; sha: string; via: "exact" | "parent"; reason: string } | { verified: false; reason: string }>}
 */
export async function verifyReleaseCi({ git = runGit, ...options }) {
	try {
		const exact = await verifyCiForSha(options);
		if (exact.verified) return { ...exact, sha: options.sha, via: "exact" };
		if (!exact.noQualifyingRun) return { verified: false, reason: exact.reason };
		const release = releaseOnlyParent({ sha: options.sha, git });
		if (!release.ok) return { verified: false, reason: `${exact.reason}; parent not eligible: ${release.reason}` };
		const parent = await verifyCiForSha({ ...options, sha: release.parent });
		if (!parent.verified) {
			return { verified: false, reason: `${exact.reason}; parent ${release.parent}: ${parent.reason}` };
		}
		return {
			verified: true,
			runId: parent.runId,
			sha: release.parent,
			via: "parent",
			reason: `${parent.reason} on parent ${release.parent}; the commit changes only ${release.files.join(", ") || "nothing"}`,
		};
	} catch (error) {
		const message = error instanceof Error ? error.message : String(error);
		return { verified: false, reason: `verification error (${message})` };
	}
}

async function main() {
	let resultFile = "";
	let viaFile = "";
	for (let i = 2; i < process.argv.length; i++) {
		if (process.argv[i] === "--result-file" && process.argv[i + 1]) {
			resultFile = process.argv[i + 1];
			i++;
		} else if (process.argv[i] === "--via-file" && process.argv[i + 1]) {
			viaFile = process.argv[i + 1];
			i++;
		}
	}

	const repository = process.env.GITHUB_REPOSITORY ?? "";
	const sha = process.env.GITHUB_SHA ?? "";
	const token = process.env.GH_TOKEN ?? "";

	const result = await verifyReleaseCi({ repository, sha, token });
	const value = result.verified ? "true" : "false";
	if (resultFile) {
		fs.writeFileSync(resultFile, `${value}\n`, "utf8");
	}
	// Which run stood for the commit: `release.yml` reruns the release-file readers only for a parent's run.
	if (viaFile) {
		fs.writeFileSync(viaFile, `${result.verified ? result.via : ""}\n`, "utf8");
	}
	if (result.verified) {
		const which = result.via === "exact" ? `${sha}` : `parent ${result.sha} of ${sha}`;
		console.log(
			`::notice::ci.yml run ${result.runId} verified all ${REQUIRED_CI_JOBS.length} required jobs for ${which} (${result.reason}); skipping duplicate test jobs in release.yml.`,
		);
	} else {
		console.log(
			`::notice::ci.yml verification did not match for ${sha || "<unknown>"} (${result.reason}); running all release.yml verification jobs.`,
		);
	}
}

if (process.argv[1] && fileURLToPath(import.meta.url) === fs.realpathSync(process.argv[1])) {
	main().catch(error => {
		const message = error instanceof Error ? error.message : String(error);
		console.log(`::notice::ci.yml verification failed closed (${message}); running all release.yml jobs.`);
	});
}
