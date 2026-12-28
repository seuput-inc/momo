/**
 * Wait on a GitHub Actions run and stop at the first failed job, not at the end of the run.
 *
 *   bun scripts/watch-run.ts <run-id>
 *   bun scripts/watch-run.ts --release [--sha <commit>]   newest release.yml run on main
 *
 * The two forms never mix: a run id with `--release` (or `--sha`) is refused (`parseArgs`).
 *
 * `gh run watch --exit-status` returns only when the whole run ends, so a 90 s lint failure cost the
 * ~9 minutes the slowest job needs before anyone could start the fix. This polls
 * `gh run view --json jobs,status,conclusion` every 60 s (`--interval <s>`, never less: each look reads the run and its
 * jobs from the GitHub account's hourly quota, which every session and project of the account shares), prints one line per job
 * state change, and on the first job that concludes `failure` or `timed_out` prints that job, its failed
 * step and the first error lines of its log, then exits 1 while the other jobs still run. A run that
 * ends in success exits 0; one that ends otherwise (cancelled) exits 1.
 *
 * A release.yml run prints `prepare`'s warnings when that job ends and the time to publication
 * against the ten-minute target. A slow release says
 * SLOW and still exits 0: it is out.
 *
 * Run it as a plain bash command and `wait` (past 60 s omp moves it to the background by itself; bash `async: true`
 * on an omp before 19.4.10), never as a foreground poll.
 * `--release` alone takes the newest run, which right after a push can still be the previous release's:
 * pass `--sha` (the pushed commit) and it waits for that commit's run to show.
 */

import { WATCH_MIN_INTERVAL_S } from "../resources/gui-bridge/gh-guard-core";
import { gh, wideReadRefusal } from "./gh-run";

const LOOKUP_ATTEMPTS = 20;
const LOOKUP_INTERVAL_MS = 3_000;
const ERROR_LINES = 15;
const TRANSIENT_ATTEMPTS = 5;
/** The owner's target for a whole release, from the push to the published assets (AGENTS.md, Release). */
export const RELEASE_TARGET_S = 600;
const RELEASE_BUDGET_S = 570;

export interface WatchedJob {
	databaseId: number;
	name: string;
	status: string;
	conclusion: string;
	startedAt: string;
	completedAt: string;
	steps: { name: string; conclusion: string }[];
}

interface RunView {
	status: string;
	conclusion: string;
	workflowName: string;
	createdAt: string;
	attempt: number;
	jobs: WatchedJob[];
}

/** What a job shows as: its conclusion once finished, its status before. */
export function jobState(job: Pick<WatchedJob, "status" | "conclusion">): string {
	return job.status === "completed" && job.conclusion ? job.conclusion : job.status;
}

/** One `name: state` line per job whose state differs from the last poll (every job on the first). */
export function changedLines(previous: ReadonlyMap<string, string>, jobs: readonly WatchedJob[]): string[] {
	const lines: string[] = [];
	for (const job of jobs) {
		const state = jobState(job);
		if (previous.get(job.name) !== state) lines.push(`${job.name}: ${state}`);
	}
	return lines;
}

// What a test or lint run says about its verdict. Chatter that merely contains "error:" (a sidecar's stderr, a
// logged rejection) counts only when no verdict line exists: it filled the first 15 lines of a vitest failure.
const VERDICT_LINE =
	/^\s*(FAIL\b|✗|×)|\bFAIL\b|AssertionError|error TS[0-9]+|##\[error\]|^\S+:\d+:\d+ \S+|Process completed with exit code/;
const ERROR_LINE = /(^| )(error:|Error:|TypeError|ReferenceError|Timed out|Timeout)|^(Error|error)/;

/** The first error lines of a job log: verdict lines first, then what `scripts/ci-failure.sh` greps, then the log's tail. */
export function errorLines(log: string, limit = ERROR_LINES): string[] {
	const clean = log.split("\n").map(line =>
		line
			.replace(/\x1b\[[0-9;]*[A-Za-z]/g, "")
			.replace(/^\S*Z /, "")
			.trimEnd(),
	);
	const verdicts = clean.filter(line => VERDICT_LINE.test(line));
	const hits = verdicts.length > 0 ? verdicts : clean.filter(line => ERROR_LINE.test(line));
	return (hits.length > 0 ? hits : clean.filter(line => line.trim() !== "").slice(-limit)).slice(0, limit);
}

function minutes(seconds: number): string {
	return `${Math.floor(seconds / 60)}m${String(Math.round(seconds % 60)).padStart(2, "0")}s`;
}

/**
 * How long a finished release run took, from its creation to the end of `publish` (a rehearsal without one: its last
 * job), the gate that ended last before that, and the binary producers every packaging job waits for, longest first.
 * A run that ended at `prepare` (the tag exists, or the changelog says Unreleased) released nothing and has no pace.
 */
export function releasePace(run: Pick<RunView, "createdAt" | "attempt" | "jobs">): string[] {
	const ran = run.jobs.filter(job => job.conclusion === "success");
	const end = (job: WatchedJob) => Date.parse(job.completedAt);
	const took = (job: WatchedJob) => `${job.name} ${minutes((end(job) - Date.parse(job.startedAt)) / 1_000)}`;
	const published = ran.find(job => job.name === "publish");
	const gates = ran.filter(job => job.name !== "publish" && job.name !== "prune").sort((a, b) => end(b) - end(a));
	const last = published ?? gates[0];
	if (!last) return [];
	if (last.name === "prepare") return ["nothing released: only prepare ran, see its notice"];
	const total = (end(last) - Date.parse(run.createdAt)) / 1_000;
	const over = total - RELEASE_TARGET_S;
	const producers = gates
		.filter(job => job.name.startsWith("bins-"))
		.sort((a, b) => end(b) - Date.parse(b.startedAt) - (end(a) - Date.parse(a.startedAt)));
	return [
		`${over > 0 ? "SLOW " : ""}${published ? "published" : "rehearsed (no publish job)"} in ${minutes(total)}, ${minutes(Math.abs(over))} ${over > 0 ? "over" : "under"} the ${RELEASE_TARGET_S / 60}-minute target${run.attempt > 1 ? ` (attempt ${run.attempt}: counts the wait before the rerun)` : ""}`,
		...(total > RELEASE_BUDGET_S && over <= 0
			? [`  WARNING ${minutes(total - RELEASE_BUDGET_S)} over the ${minutes(RELEASE_BUDGET_S)} release budget`]
			: []),
		`  last gate: ${gates[0] ? took(gates[0]) : "none"}; producers: ${producers.map(took).join(", ")}`,
	];
}

export type WatchArgs =
	{ runId: number; intervalS: number } | { release: true; sha: string | undefined; intervalS: number };

/**
 * The command line: `<run-id>` or `--release [--sha <commit>]`, either with `[--interval <s>]` (raised to
 * `WATCH_MIN_INTERVAL_S`). A string says what is wrong with it.
 */
export function parseArgs(argv: readonly string[]): WatchArgs | string {
	let runId: number | undefined;
	let release = false;
	let sha: string | undefined;
	let intervalS = WATCH_MIN_INTERVAL_S;
	for (let i = 0; i < argv.length; i++) {
		const arg = argv[i];
		if (arg === "--release") release = true;
		else if (arg === "--sha") {
			sha = argv[++i];
			if (sha === undefined) return "--sha needs a commit";
		} else if (arg === "--interval") intervalS = Number(argv[++i]);
		else if (/^\d+$/.test(arg)) runId = Number(arg);
		else return `unknown argument ${arg}`;
	}
	if (!Number.isFinite(intervalS) || intervalS <= 0) return "--interval needs seconds above 0";
	intervalS = Math.max(intervalS, WATCH_MIN_INTERVAL_S);
	if (sha && !release) return "--sha goes with --release";
	if (release === (runId !== undefined)) return "give a run id or --release, not both or neither";
	return runId !== undefined ? { runId, intervalS } : { release: true, sha, intervalS };
}

function usage(message: string): never {
	console.error(
		`watch-run: ${message}\nusage: bun scripts/watch-run.ts <run-id> | --release [--sha <commit>] [--interval <s>]`,
	);
	process.exit(2);
}

function say(line: string): void {
	console.log(`${new Date().toTimeString().slice(0, 8)} ${line}`);
}

async function findReleaseRun(sha: string | undefined): Promise<number> {
	for (let attempt = 0; attempt < LOOKUP_ATTEMPTS; attempt++) {
		const listed = gh([
			"run",
			"list",
			"--workflow",
			"release.yml",
			"--branch",
			"main",
			"--limit",
			"10",
			"--json",
			"databaseId,headSha",
		]);
		if (listed.ok) {
			const rows = JSON.parse(listed.out) as { databaseId: number; headSha: string }[];
			const row = sha ? rows.find(r => r.headSha.startsWith(sha)) : rows[0];
			if (row) return row.databaseId;
		}
		if (!sha) break;
		await Bun.sleep(LOOKUP_INTERVAL_MS);
	}
	console.error(`watch-run: no release.yml run on main${sha ? ` for ${sha}` : ""}`);
	process.exit(2);
}

function viewRun(id: number): RunView {
	let last = "";
	for (let attempt = 0; attempt < TRANSIENT_ATTEMPTS; attempt++) {
		const viewed = gh(["run", "view", String(id), "--json", "status,conclusion,workflowName,createdAt,attempt,jobs"]);
		if (viewed.ok) return JSON.parse(viewed.out) as RunView;
		last = viewed.err;
		// A bad id never recovers; a dropped connection does.
		if (/could not resolve|not found|HTTP 404/i.test(last)) break;
		Bun.sleepSync(2_000);
	}
	console.error(`watch-run: gh run view ${id}: ${last}`);
	process.exit(2);
}

function failedJobLog(jobId: number): { log: string } | { error: string } {
	// The log of a finished job is there while the run still goes (`gh run view --log-failed` refuses until
	// the whole run ends). gh 2.97+ refuses a body holding terminal escapes without --allow-escape-sequences,
	// which older gh does not know.
	const path = `repos/{owner}/{repo}/actions/jobs/${jobId}/logs`;
	const first = gh(["api", "--allow-escape-sequences", path]);
	const fetched = first.ok ? first : gh(["api", path]);
	return fetched.ok ? { log: fetched.out } : { error: fetched.err || fetched.out.trim() };
}

function reportFailure(runId: number, job: WatchedJob): void {
	const failedSteps = job.steps.filter(step => step.conclusion === "failure").map(step => step.name);
	say(`FAILED ${job.name} (${job.conclusion}) — run ${runId}`);
	if (failedSteps.length > 0) console.log(`  failed step: ${failedSteps.join(", ")}`);
	const fetched = failedJobLog(job.databaseId);
	if ("error" in fetched) console.log(`  log unavailable: ${fetched.error}`);
	else for (const line of errorLines(fetched.log)) console.log(`  ${line}`);
	console.log(`  full log: gh run view ${runId} --log-failed --job ${job.databaseId}`);
}

/** `prepare`'s `::warning::` lines. A failed lookup is said, never taken for "no warnings". */
function reportWarnings(job: WatchedJob): void {
	const read = gh([
		"api",
		`repos/{owner}/{repo}/check-runs/${job.databaseId}/annotations`,
		"--jq",
		'.[] | select(.annotation_level == "warning") | .message',
	]);
	if (!read.ok) say(`${job.name}: warnings unavailable: ${read.err}`);
	else for (const line of read.out.split("\n").filter(text => text.trim() !== "")) say(`WARNING ${job.name}: ${line}`);
}

async function main(argv: string[]): Promise<number> {
	const args = parseArgs(argv);
	if (typeof args === "string") usage(args);
	const { intervalS } = args;
	// A watch is a wide read: an agent's starts only while the quota is above its floor (gh-guard.ts; a person's always).
	const refused = wideReadRefusal(["run", "watch", "runId" in args ? String(args.runId) : "--release"]);
	if (refused) {
		console.error(`watch-run: ${refused}`);
		return 2;
	}
	const id = "runId" in args ? args.runId : await findReleaseRun(args.sha);
	say(`watching run ${id}`);

	const seen = new Map<string, string>();
	for (;;) {
		const run = viewRun(id);
		for (const line of changedLines(seen, run.jobs)) say(line);
		const prepare = run.workflowName === "release" ? run.jobs.find(job => job.name === "prepare") : undefined;
		if (prepare && jobState(prepare) === "success" && seen.get("prepare") !== "success") reportWarnings(prepare);
		for (const job of run.jobs) seen.set(job.name, jobState(job));
		const failed = run.jobs.find(job => job.conclusion === "failure" || job.conclusion === "timed_out");
		if (failed) {
			reportFailure(id, failed);
			return 1;
		}
		if (run.status === "completed") {
			say(`run ${id}: ${run.conclusion}`);
			if (run.workflowName === "release" && run.conclusion === "success")
				for (const line of releasePace(run)) say(line);
			return run.conclusion === "success" ? 0 : 1;
		}
		await Bun.sleep(intervalS * 1_000);
	}
}

if (import.meta.main) process.exit(await main(process.argv.slice(2)));
