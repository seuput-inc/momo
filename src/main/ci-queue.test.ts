/**
 * The check queue is managed by the workflows, not by whoever dispatches (.momo/rules/e2e-ci-windows.md › CI › The check
 * queue). Three rules, each pinned where a later edit would silently lose it:
 *
 *  1. Overlapping runs cancel themselves: main has one run going and the newest waiting, any other ref its newest run.
 *  2. Every macOS job of a dispatchable workflow sits behind the queue gate without locking out another workflow or ref.
 *  3. A commit with a green run of the same name is not run again.
 *
 * GitHub's own side of 1 and 2 (one holder and one waiting request per concurrency group, the newest waiting request
 * replacing an older one, `cancel-in-progress` read from the arriving run) was observed on the runners, not here; this
 * file keeps the workflows shaped so that side applies, and runs the gate's dedupe step as it runs there.
 */
import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import { parse } from "yaml";

const REPO = path.join(__dirname, "../..");
const WORKFLOWS = path.join(REPO, ".github", "workflows");

interface Step {
	id?: string;
	name?: string;
	run?: string;
	if?: string;
	"continue-on-error"?: boolean;
}

interface Job {
	"runs-on"?: unknown;
	uses?: string;
	needs?: string | string[];
	if?: string | boolean;
	with?: Record<string, unknown>;
	concurrency?: { group?: string; "cancel-in-progress"?: unknown };
	strategy?: { matrix?: { os?: string } };
	steps?: Step[];
}

interface Workflow {
	"run-name"?: string;
	on: Record<string, { inputs?: Record<string, unknown>; branches?: string[] } | null>;
	concurrency?: { group: string; "cancel-in-progress": unknown };
	jobs: Record<string, Job>;
}

const load = (name: string): Workflow => parse(fs.readFileSync(path.join(WORKFLOWS, name), "utf8")) as Workflow;
const files = fs.readdirSync(WORKFLOWS).filter(name => name.endsWith(".yml"));
const workflows = new Map(files.map(name => [name, load(name)]));

/** release.yml and skills-bump.yml are outside the queue rules: the release always runs first, the bump is one scheduled job with a group of its own. */
const OUTSIDE_THE_QUEUE: Record<string, true> = { "release.yml": true, "skills-bump.yml": true };

function localCall(job: Job): string | undefined {
	return job.uses?.startsWith("./.github/workflows/") ? path.basename(job.uses) : undefined;
}

function needsOf(job: Job): string[] {
	return typeof job.needs === "string" ? [job.needs] : (job.needs ?? []);
}

/** A job takes a macOS runner: it runs on one, runs on a matrix that lists one, or calls a workflow whose jobs do. */
function bearsMac(job: Job, seen = new Set<string>()): boolean {
	const runsOn = String(job["runs-on"] ?? "");
	if (runsOn.includes("macos")) return true;
	if (runsOn.includes("matrix.") && JSON.stringify(job.strategy?.matrix ?? {}).includes("macos")) return true;
	const called = localCall(job);
	if (!called || seen.has(called)) return false;
	seen.add(called);
	return Object.values(workflows.get(called)?.jobs ?? {}).some(inner => bearsMac(inner, seen));
}

/** The jobs of a workflow a person can dispatch (or the schedule starts), which the queue rules cover. */
const queued = [...workflows].filter(([name, wf]) => {
	if (OUTSIDE_THE_QUEUE[name]) return false;
	return "workflow_dispatch" in wf.on || "schedule" in wf.on;
});

function chain(wf: Workflow, id: string, seen = new Set<string>()): string[] {
	if (seen.has(id)) return [];
	seen.add(id);
	return [id, ...needsOf(wf.jobs[id] ?? {}).flatMap(dep => chain(wf, dep, seen))];
}

describe("every macOS job of a dispatchable workflow", () => {
	const macJobs = queued.flatMap(([name, wf]) =>
		Object.entries(wf.jobs)
			.filter(([, job]) => bearsMac(job))
			.map(([id, job]) => ({ name, id, job, wf })),
	);

	it("is found where it is expected, so this test cannot pass by finding none", () => {
		const found = macJobs.map(({ name, id }) => `${name}:${id}`).sort();
		expect(found).toEqual(["ci.yml:mac", "flake-probe.yml:probe"]);
	});

	it("leaves concurrency to the workflow so other macOS gates can finish", () => {
		for (const { name, id, job, wf } of macJobs) {
			expect(job.concurrency, `${name}:${id}`).toBeUndefined();
			expect(wf.concurrency?.group, name).toContain(`${name.replace(/\.yml$/, "")}-`);
			expect(wf.concurrency?.group, name).toContain("github.ref");
		}
	});

	it("starts only after the queue gate has run", () => {
		for (const { name, id, wf } of macJobs) {
			const trail = chain(wf, id);
			expect(trail, `${name}:${id}`).toContain("gate");
			expect(wf.jobs.gate?.uses, name).toBe("./.github/workflows/queue-gate.yml");
		}
	});
});

describe("main and any other ref", () => {
	const ci = workflows.get("ci.yml") as Workflow;

	it("keeps dev and main pushes independent; only a main release substitutes its own checks", () => {
		expect(ci.on.push?.branches).toEqual(["main", "dev"]);
		expect(workflows.get("release.yml")?.on.push?.branches).toEqual(["main"]);
		expect(ci.concurrency?.group).toContain("github.event_name == 'push' && format('ci-{0}', github.ref_name) ||");
		expect(ci.concurrency?.["cancel-in-progress"]).toContain(
			"github.event_name != 'push' || (github.ref == 'refs/heads/main' && startsWith(github.event.head_commit.message, 'release: v'))",
		);
		for (const id of ["static", "build"]) {
			expect(ci.jobs[id]?.if, id).toContain(
				"(github.ref != 'refs/heads/main' || !startsWith(github.event.head_commit.message, 'release: v'))",
			);
		}
		// A dev push is light (#45): the heavy checks run on main's pushes, dispatches and pull requests, and once per
		// release in release.yml, never on every dev push.
		for (const id of ["check", "native"]) {
			expect(ci.jobs[id]?.if, id).toContain(
				"(github.event_name != 'push' || (github.ref == 'refs/heads/main' && !startsWith(github.event.head_commit.message, 'release: v')))",
			);
		}
		for (const id of ["win-native-bin", "win-platform"]) {
			expect(ci.jobs[id]?.if, id).toContain(
				"(github.event_name == 'push' && github.ref == 'refs/heads/main' && !startsWith(github.event.head_commit.message, 'release: v'))",
			);
		}
	});

	it("names a dispatch by what it was asked to run, in step with its group, so the same inputs are the same run", () => {
		const key = (text: string, before: string, after: string) => {
			const start = text.indexOf(before);
			const end = text.lastIndexOf(after);
			expect(start, text).toBeGreaterThanOrEqual(0);
			return text.slice(start + before.length, end);
		};
		const inName = key(ci["run-name"] ?? "", "format('ci [{0}]', ", ")) || ''");
		const inGroup = key(ci.concurrency?.group ?? "", "format('ci-{0}-{1}', github.ref, ", ")) }}");
		expect(inName).toBe(inGroup);
		// A new input that changes what runs must change the name, or two different runs read as one.
		for (const input of Object.keys(ci.on.workflow_dispatch?.inputs ?? {})) {
			if (input === "force") continue;
			expect(inName, input).toContain(`inputs.${input}`);
		}
	});

	it("names the nightly's dispatches by their inputs too", () => {
		const nightly = workflows.get("e2e-nightly.yml") as Workflow;
		for (const input of Object.keys(nightly.on.workflow_dispatch?.inputs ?? {})) {
			if (input === "force") continue;
			expect(nightly["run-name"], input).toContain(`inputs.${input}`);
		}
	});

	it("leaves release.yml first in line: never cancelled, no gate, no lane", () => {
		const release = workflows.get("release.yml") as Workflow;
		// biome-ignore lint/suspicious/noTemplateCurlyInString: a GitHub Actions expression, matched as written
		expect(release.concurrency).toEqual({ group: "release-${{ github.ref }}", "cancel-in-progress": false });
		for (const job of Object.values(release.jobs)) {
			expect(job.uses ?? "").not.toContain("queue-gate");
			expect(job.concurrency).toBeUndefined();
		}
	});
});

it("hands Vitest the checkout only after verifying both freshly built and cached binaries", () => {
	const action = parse(fs.readFileSync(path.join(WORKFLOWS, "../actions/install/action.yml"), "utf8"));
	const steps = (action.runs.steps as Step[]).filter(step => step.run?.includes("MOMO_TEST_NATIVE_CHECKOUT"));
	expect(steps).toHaveLength(1);
	expect(steps[0].if).toBe("(inputs.native || inputs.electron) == 'true'");
	expect(steps[0].run).toMatch(
		/set -euo pipefail\s+bun scripts\/build-native\.ts --check\s+echo "MOMO_TEST_NATIVE_CHECKOUT=\$GITHUB_WORKSPACE" >> "\$GITHUB_ENV"/,
	);
});

describe("the macOS checks of a push to main", () => {
	const mac = workflows.get("mac-checks.yml") as Workflow;
	const main = workflows.get("mac-main.yml") as Workflow & { on: { push: { branches: string[] } } };

	it("are the four macOS checks, each on a macOS runner and none reading the caller's flags", () => {
		expect(Object.keys(mac.jobs).sort()).toEqual(["mac-native", "mac-smoke", "memory", "native"]);
		for (const [id, job] of Object.entries(mac.jobs)) {
			expect(job["runs-on"], id).toBe("macos-latest");
			// In a called workflow `inputs` is its own, not the dispatch's: admission is the caller's `if`.
			const callerInput = /(?<![\w.-])inputs\s*(?:\.|\[)/i;
			expect(String(job.if ?? ""), id).not.toMatch(callerInput);
			expect(JSON.stringify(job.steps), id).not.toMatch(callerInput);
		}
	});

	it("run from mac-main.yml, a queue of their own: one run going, the newest push waiting, a release commit ends both", () => {
		expect(Object.keys(main.on)).toEqual(["push"]);
		expect(main.on.push.branches).toEqual(["main"]);
		expect(main.concurrency?.group).toBe("mac-main");
		expect(String(main.concurrency?.["cancel-in-progress"])).toBe(
			// biome-ignore lint/suspicious/noTemplateCurlyInString: a GitHub Actions expression, matched as written
			"${{ startsWith(github.event.head_commit.message, 'release: v') }}",
		);
		expect(Object.keys(main.jobs)).toEqual(["mac"]);
		expect(main.jobs.mac?.uses).toBe("./.github/workflows/mac-checks.yml");
		expect(main.jobs.mac?.if).toContain("!startsWith(github.event.head_commit.message, 'release: v')");
		// Both push workflows ignore the same files; only main starts the separate macOS checks.
		const ci = workflows.get("ci.yml") as Workflow;
		expect(main.on.push).toEqual({ ...ci.on.push, branches: ["main"] });
	});

	it("are reached by no other workflow's job, so each macOS run of a push is in that queue", () => {
		const callers = [...workflows]
			.flatMap(([name, wf]) => Object.entries(wf.jobs).map(([id, job]) => ({ name, id, uses: localCall(job) })))
			.filter(call => call.uses === "mac-checks.yml")
			.map(call => `${call.name}:${call.id}`);
		expect(callers.sort()).toEqual(["ci.yml:mac", "mac-main.yml:mac"]);
	});
});

describe.skipIf(process.platform === "win32")("shell dispatch", () => {
	it("lets any pushed ref ask for macOS", () => {
		const dir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-shell-admission-"));
		try {
			fs.writeFileSync(
				path.join(dir, "gh"),
				`#!/bin/sh
echo '{}'
`,
				{ mode: 0o755 },
			);
			const run = (args: string[]) =>
				spawnSync("bun", [path.join(REPO, "scripts/ci-run.ts"), ...args, "--dry-run"], {
					encoding: "utf8",
					env: {
						...process.env,
						PATH: `${dir}${path.delimiter}${process.env.PATH ?? ""}`,
					},
				});
			expect(run(["ci", "--ref", "unlisted", "-f", "mac=true"]).status).toBe(0);
			expect(run(["ci.yml", "--ref", "main", "-f", "mac=true"]).status).toBe(0);
		} finally {
			fs.rmSync(dir, { recursive: true, force: true });
		}
	});
});

describe("the queue gate's steps, run as the runner runs them", () => {
	const gate = workflows.get("queue-gate.yml") as Workflow;
	const step = (id: string): Step => {
		const found = gate.jobs.gate?.steps?.find(candidate => candidate.id === id || candidate.name === id);
		if (!found?.run) throw new Error(`queue-gate.yml has no step ${id}`);
		return found;
	};
	// The gate's dedupe step runs on ubuntu-latest only. Each case starts bash, jq and a fake gh script per
	// call, which took 120 s for this file on a loaded Windows runner (run 43452782575, a 20 s timeout), so they run
	// where the steps run and on a developer's POSIX machine.
	const posix = process.platform !== "win32";
	const bash = posix && spawnSync("bash", ["--version"]).status === 0;
	const jq = posix && spawnSync("jq", ["--version"]).status === 0;
	const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "momo-queue-gate-"));
	afterAll(() => fs.rmSync(scratch, { recursive: true, force: true }));

	/** A `gh` and a `sleep` on PATH that answer the two lookups the step makes and record a cancel; `jq` is the real one. `gh run cancel` fails as it did on a runner with no checkout (run 43445139041): the cancel must go through the API. */
	function dedupe(title: string, runs: { id: number; display_title: string }[], env: Record<string, string> = {}) {
		const dir = fs.mkdtempSync(path.join(scratch, "bin-"));
		const cancelled = path.join(dir, "cancelled");
		fs.writeFileSync(path.join(dir, "runs.json"), JSON.stringify({ workflow_runs: runs }));
		fs.writeFileSync(
			path.join(dir, "gh"),
			[
				"#!/bin/sh",
				'case "$1 $2" in',
				`  "api repos/o/r/actions/runs/7") echo '${title}' ;;`,
				`  "api repos/o/r/actions/workflows/ci.yml/runs?head_sha=abc&event=workflow_dispatch&status=success&per_page=100") cat "${dir}/runs.json" ;;`,
				`  "api --method") echo "$4" | sed 's#.*/runs/\\([0-9]*\\)/cancel#\\1#' >> "${cancelled}" ;;`,
				'  "run cancel") echo "failed to determine base repo: not a git repository" >&2; exit 1 ;;',
				'  *) echo "unexpected gh $*" >&2; exit 9 ;;',
				"esac",
				"",
			].join("\n"),
			{ mode: 0o755 },
		);
		fs.writeFileSync(path.join(dir, "sleep"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
		const result = spawnSync("bash", ["-c", step("The same commit and inputs are checked once").run ?? ""], {
			env: {
				PATH: `${dir}${path.delimiter}${process.env.PATH ?? ""}`,
				GH_TOKEN: "t",
				GITHUB_STEP_SUMMARY: path.join(dir, "summary"),
				REPO: "o/r",
				RUN_ID: "7",
				SHA: "abc",
				WORKFLOW: "ci.yml",
				...env,
			},
			encoding: "utf8",
		});
		const cancels = fs.existsSync(cancelled) ? fs.readFileSync(cancelled, "utf8").trim().split("\n") : [];
		return { status: result.status, cancels, out: result.stdout };
	}

	it.skipIf(!bash || !jq)("cancels a run whose commit already has a green run of the same name, and only that", () => {
		const mine = "ci [batch mac ]";
		const green = [{ id: 5, display_title: mine }];
		const twin = dedupe(mine, green);
		expect(twin.cancels).toEqual(["7"]);
		expect(twin.out).toContain("https://github.com/o/r/actions/runs/5");
		// Another name, no green run, the run itself, or a name that carries no inputs: nothing to cancel.
		expect(dedupe(mine, [{ id: 5, display_title: "ci [batch ]" }]).cancels).toEqual([]);
		expect(dedupe(mine, []).cancels).toEqual([]);
		expect(dedupe(mine, [{ id: 7, display_title: mine }]).cancels).toEqual([]);
		const unnamed = dedupe("ci", [{ id: 5, display_title: "ci" }]);
		expect(unnamed).toMatchObject({ status: 0, cancels: [] });
	});

	it("runs only for a first attempt of a dispatch that did not ask to be forced, and fails open", () => {
		const dedupeStep = step("The same commit and inputs are checked once");
		expect(dedupeStep.if).toContain("github.event_name == 'workflow_dispatch'");
		expect(dedupeStep.if).toContain("!inputs.force");
		expect(dedupeStep.if).toContain("inputs.dedupe");
		expect(dedupeStep.if).toContain("github.run_attempt == 1");
		expect(dedupeStep["continue-on-error"]).toBe(true);
	});
});
