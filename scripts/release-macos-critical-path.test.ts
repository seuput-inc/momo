import { EventEmitter } from "node:events";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import { describe, expect, it, vi } from "vitest";
import { parse } from "yaml";
import {
	canSplitUnitBinary,
	discoverTestBinaries,
	executionPlans,
	HEAVY_FIRST_CRATES,
	invocationBatches,
	MAX_BATCH_CHARS,
	missingLibBinaries,
	orderPlans,
	runPlans,
	runPool,
	watchBatch,
} from "../.github/actions/native-check/unit-shard.mjs";

const ROOT = join(import.meta.dirname, "..");

interface WorkflowStep {
	id?: string;
	name?: string;
	if?: string;
	"continue-on-error"?: boolean;
	uses?: string;
	run?: string;
	with?: Record<string, unknown>;
	env?: Record<string, unknown>;
}

interface WorkflowJob {
	name?: string;
	if?: string;
	"runs-on"?: string;
	needs?: string | string[];
	steps?: WorkflowStep[];
	strategy?: {
		matrix?: {
			shard?: number[];
			include?: Array<Record<string, unknown>>;
		};
	};
}

interface ReleaseWorkflow {
	jobs: Record<string, WorkflowJob>;
}

interface CompositeAction {
	runs: {
		steps: WorkflowStep[];
	};
}

const releaseWorkflow = parse(readFileSync(join(ROOT, ".github/workflows/release.yml"), "utf8")) as ReleaseWorkflow;

const needsOf = (job: WorkflowJob) => (typeof job.needs === "string" ? [job.needs] : (job.needs ?? []));
/** A job that starts with the run's first wave: it waits for `prepare` alone. */
const isWave1 = (job: WorkflowJob) => needsOf(job).every(dep => dep === "prepare");
/** How many macOS runners a job starts (each matrix entry one). */
function macRunners(job: WorkflowJob | undefined): number {
	const runsOn = String(job?.["runs-on"] ?? "");
	const shards = job?.strategy?.matrix?.shard;
	const include = job?.strategy?.matrix?.include;
	if (runsOn.startsWith("macos"))
		return Array.isArray(shards) ? shards.length : Array.isArray(include) ? include.length : 1;
	if (runsOn.includes("matrix.os") && Array.isArray(include))
		return include.filter(entry => String(entry.os ?? "").startsWith("macos")).length;
	return 0;
}
const nativeCheckAction = parse(
	readFileSync(join(ROOT, ".github/actions/native-check/action.yml"), "utf8"),
) as CompositeAction;

describe("release.yml macOS critical path guards (#202)", () => {
	it("drains cancelled mac-main.yml runs in prepare before Wave 1 dispatches macOS runners", () => {
		const step = releaseWorkflow.jobs.prepare?.steps?.find(item => item.name === "Cancel duplicate mac-main runs");
		expect(step).toBeDefined();
		const run = step?.run ?? "";
		expect(run).toContain("actions/workflows/mac-main.yml/runs");
		expect(run).toContain("/cancel");
		// Wait in a bounded, fail-open loop until cancelled mac-main runs report completed so their
		// shutting-down runners do not collide with Wave 1's 8 macOS jobs and trigger MacCloud's 300 s backoff.
		expect(run).toContain("cancelled_ids");
		expect(run).toContain("deadline=");
		expect(run).toContain(".status");
		expect(run).toContain('"completed"');
	});

	it("runs build:agent-desktop after momo-bin is restored on both mac and win so ensureNative never cold-compiles momo-core", () => {
		for (const [jobName, producerName] of [
			["mac", "bins-mac"],
			["win", "bins-win (windows, core)"],
		] as const) {
			const steps = releaseWorkflow.jobs[jobName]?.steps ?? [];
			const waitIdx = steps.findIndex(step => step.run?.includes(`scripts/ci-wait-job.sh "${producerName}"`));
			const artifact = jobName === "mac" ? "macos-app-core" : "windows-app-core";
			const nativeRestoreIdx = steps.findIndex(
				step => step.uses === "./.github/actions/run-artifact" && step.with?.name === artifact,
			);
			const agentDesktopIdx = steps.findIndex(step => step.run === "bun run build:agent-desktop");
			const packageIdx = steps.findIndex(step => step.name === "Package");

			expect(waitIdx, `${jobName}: wait step`).toBeGreaterThan(-1);
			expect(steps[waitIdx].run).toContain("--required");
			expect(nativeRestoreIdx, `${jobName}: native restore`).toBe(waitIdx + 1);
			expect(steps[nativeRestoreIdx].with?.path).toBe(".cache/momo-bin");
			expect(steps.some(step => step.with?.native === "true")).toBe(false);
			const check = steps[nativeRestoreIdx + 1].run;
			expect(check).toContain("bun scripts/build-native.ts --check");
			if (jobName === "mac") expect(check).toContain("chmod +x .cache/momo-bin/darwin-arm64/{momo,momo-core}");
			expect(agentDesktopIdx, `${jobName}: agent-desktop after native check`).toBeGreaterThan(nativeRestoreIdx + 1);
			expect(agentDesktopIdx, `${jobName}: agent-desktop before Package`).toBeLessThan(packageIdx);
		}
		const producer = releaseWorkflow.jobs["bins-mac"].steps ?? [];
		const upload = producer.findIndex(step => step.name === "Upload checked macOS binaries");
		expect(producer[upload - 1].name).toBe("Stage checked native binaries");
		expect(producer[upload].with).toMatchObject({
			name: "macos-app-core",
			path: ".cache/momo-bin",
			"if-no-files-found": "error",
			overwrite: true,
		});
	});

	it("starts both native lints beside packaging within eight macOS runners (#1162)", () => {
		let macWave1 = 0;
		for (const job of Object.values(releaseWorkflow.jobs)) if (isWave1(job)) macWave1 += macRunners(job);
		expect(macWave1).toBe(8);
		const { jobs } = releaseWorkflow;
		for (const job of ["mac", "bins-mac", "tauri", "memory"]) {
			expect(jobs[job]?.needs, job).toBe("prepare");
			expect(jobs[job]?.if, job).toBe("needs.prepare.outputs.release == 'true'");
			expect(jobs.publish.needs, job).toContain(job);
			expect(jobs.publish.if, job).toContain(`needs.${job}.result == 'success'`);
		}
	});

	it("starts every later macOS job on a runner a macOS job it needs gives back, so no burst passes wave 1's (#706)", () => {
		const jobs = releaseWorkflow.jobs;
		const takers = new Map<string, string[]>();
		for (const [name, job] of Object.entries(jobs)) {
			if (isWave1(job) || macRunners(job) === 0) continue;
			const donors = needsOf(job).filter(dep => macRunners(jobs[dep]) > 0);
			expect(donors, `${name} needs no macOS job to free its runner`).not.toEqual([]);
			for (const donor of donors) takers.set(donor, [...(takers.get(donor) ?? []), name]);
		}
		for (const [donor, names] of takers)
			expect(
				names.reduce((sum, name) => sum + macRunners(jobs[name]), 0),
				donor,
			).toBeLessThanOrEqual(macRunners(jobs[donor]));
		expect(Object.fromEntries(takers)).toEqual({
			"bins-mac": ["tauri-mac-test"],
			memory: ["tauri-mac-clippy"],
			"native-mac-targets": ["mac-smoke"],
			"tauri-mac-clippy": ["release-update-mac"],
		});
	});

	it("requires smoke even when the targets lint fails or verified CI supplied it", () => {
		const { jobs } = releaseWorkflow;
		expect(jobs["mac-smoke"].needs).toEqual(["prepare", "native-mac-targets"]);
		expect(jobs["mac-smoke"].if).toBe(
			"!cancelled() && needs.prepare.result == 'success' && needs.prepare.outputs.release == 'true'",
		);
		expect(jobs.publish.needs).toContain("mac-smoke");
		expect(jobs.publish.if).toContain("needs.mac-smoke.result == 'success'");
	});

	it("requires the signed Mac update independently of the Tauri lint result and verified CI", () => {
		const { jobs } = releaseWorkflow;
		expect(jobs["release-update-mac"].needs).toEqual(["prepare", "tauri-mac-clippy"]);
		expect(jobs["release-update-mac"].if).toBe(
			"!cancelled() && needs.prepare.result == 'success' && needs.prepare.outputs.release == 'true' && " +
				"github.ref == 'refs/heads/main' && needs.prepare.outputs.has_prior_release == 'true'",
		);
		expect(jobs.publish.if).toContain("needs.release-update-mac.result == 'success'");
	});

	it("runs the WebDriver tests once per OS on the Clippy cache and keeps all four Tauri checks (#1124)", () => {
		const { jobs } = releaseWorkflow;
		const first = jobs["tauri-mac-clippy"];
		expect(first.steps).toEqual(jobs.tauri.steps);
		expect(first["runs-on"]).toBe("macos-latest");
		expect(first.strategy?.matrix?.include).toEqual([{ name: "macos arm64 clippy & automation", mode: "clippy" }]);
		expect(jobs.tauri.strategy?.matrix?.include?.map(entry => [entry.os, entry.mode])).toEqual([
			["windows-latest", "test"],
			["windows-latest", "clippy"],
		]);
		const test = jobs["tauri-mac-test"];
		expect(test["runs-on"]).toBe("macos-latest");
		expect(test.strategy?.matrix?.include).toEqual([{ name: "macos arm64 test", mode: "test" }]);
		expect(test.steps).toEqual(jobs.tauri.steps);
		expect(first.needs).toEqual(["prepare", "memory"]);
		expect(first.if).toBe(test.if);
		expect(jobs.publish.needs).toContain("tauri-mac-clippy");
		expect(jobs.publish.if).toContain("needs.tauri-mac-clippy.result == 'success'");
		expect(test.needs).toEqual(["prepare", "bins-mac"]);
		expect(test.if).toBe(
			// biome-ignore lint/suspicious/noTemplateCurlyInString: GitHub Actions expression matched literally
			"${{ !cancelled() && needs.prepare.result == 'success' && needs.prepare.outputs.release == 'true' }}",
		);
		expect(test.steps?.find(step => step.uses === "./.github/actions/native-toolchain")?.with?.["shared-key"]).toBe(
			// biome-ignore lint/suspicious/noTemplateCurlyInString: GitHub Actions expression matched literally
			"${{ matrix.mode == 'clippy' && 'tauri-check-clippy-debug0' || 'tauri-check-test-debug0' }}",
		);
		const automation = test.steps?.filter(step =>
			step.run?.includes("--features test-automation -- automation::tests"),
		);
		expect(automation).toHaveLength(1);
		expect(automation?.[0].if).toBe("matrix.mode == 'clippy'");
		expect(automation?.[0].run).toBe(
			"cargo test --locked --manifest-path native/momo/crates/tauri-shell/Cargo.toml --features test-automation -- automation::tests",
		);
		expect(automation?.[0]["continue-on-error"]).toBeUndefined();
		expect(first.steps?.find(step => step.name === "Check the native host")?.run).toContain(
			"--all-targets --features test-automation -- -D warnings",
		);
		expect(jobs.publish.needs).toContain("tauri-mac-test");
		expect(jobs.publish.if).toContain("needs.tauri-mac-test.result == 'success'");
		const alert = test.steps?.find(step => step.run?.includes("--test mac_alert"));
		expect(alert?.if).toBe("matrix.mode == 'test' && runner.os == 'macOS'");
		expect(jobs.memory.steps).toContainEqual(
			expect.objectContaining({
				run: "cargo test --locked --release -p ai-memory-store --lib v85_backup::tests",
				"working-directory": "native/memory",
			}),
		);
		expect(jobs.publish.needs).toContain("memory");
		expect(jobs.publish.if).toContain("needs.memory.result == 'success'");
	});

	it("stages the test host once during packaging and only smokes the verified DMG (#668)", () => {
		const jobs = releaseWorkflow.jobs;
		expect(jobs["bins-mac-test"]).toBeUndefined();
		const release = jobs.mac.steps?.filter(step => step.uses === "./.github/actions/tauri-shell");
		expect(release).toEqual([{ uses: "./.github/actions/tauri-shell" }]);
		const steps = jobs["mac-smoke"]?.steps ?? [];
		const hosts = steps.filter(step => step.uses === "./.github/actions/tauri-shell");
		expect(hosts).toEqual([{ uses: "./.github/actions/tauri-shell", with: { "test-automation": "true" } }]);
		const join = steps.findIndex(step => step.uses === "./.github/actions/update-candidate");
		expect(join).toBeGreaterThan(steps.indexOf(hosts[0]));
		const probes = steps.findIndex(step => step.id === "launch-tools");
		expect(probes).toBeGreaterThan(-1);
		expect(probes).toBeLessThan(join);
		expect(steps[probes].run).toBe("bash scripts/mac-launch-check.sh --prepare");
		expect(steps[join]?.with).toMatchObject({ producer: "mac", path: expect.stringMatching(/\/mac-smoke-dmg$/) });
		expect(steps[join + 1]?.run).toContain("hdiutil attach -nobrowse -readonly");
		expect(steps[join + 1]?.run).toContain('ditto "$MNT/Momo.app" "$RUNNER_TEMP/test-app/Momo.app"');
		const smoke = steps[join + 2]?.run;
		expect(smoke).not.toContain("ditto ");
		expect(smoke).toContain("codesign --verify --strict");
		expect(smoke).toContain("tauri-release-automation-check.ts --expect-automation");
		expect(smoke).toContain("MOMO_TEST_EDIT_MENU=1 bun scripts/tauri-native-smoke.ts");
		expect(steps[join + 3].run).toBe('bash scripts/mac-launch-check.sh "$RUNNER_TEMP/test-app/Momo.app"');
		expect(steps[join + 3].env?.MOMO_LAUNCH_TOOLS).toContain("steps.launch-tools.outputs.tools");
		expect(JSON.stringify(steps)).not.toContain("ci-wait-job.sh");
	});

	it("keeps distinct staged and Cargo caches for the shipping and WebDriver hosts, checking both on hits", () => {
		const action = parse(
			readFileSync(join(ROOT, ".github/actions/tauri-shell/action.yml"), "utf8"),
		) as CompositeAction;
		const steps = action.runs.steps;
		const cache = steps.find(step => step.id === "shell-cache");
		expect(cache?.with?.key).toContain("inputs.test-automation == 'true' && 'test-automation-no-lto' || 'release'");
		expect(cache?.with?.key).toContain("steps.inputs.outputs.digest");
		const toolchain = steps.find(step => step.uses === "./.github/actions/native-toolchain");
		expect(toolchain?.with?.["shared-key"]).toContain(
			"inputs.test-automation == 'true' && 'tauri-shell-automation-no-lto' || 'tauri-shell'",
		);
		const build = steps.find(step => step.run?.includes("bun run build:tauri -- $FLAG"));
		for (const step of [toolchain, build]) expect(step?.if).toBe("steps.shell-cache.outputs.cache-hit != 'true'");
		const check = steps.at(-1);
		expect(check?.if).toBeUndefined();
		expect(check?.["continue-on-error"]).toBeUndefined();
		expect(check?.env?.TEST_AUTOMATION).toContain("inputs.test-automation");
		expect(check?.run).toContain("bun run build:tauri -- --check $FLAG");
	});
});

describe("native-check parallel unit binary execution (#202)", () => {
	const target = { name: "momo_agentctl", manifestPath: "agentctl/Cargo.toml", executable: "unit", kinds: ["lib"] };

	it("runs unsharded cargo test (unit) through unit-shard.mjs 1/1 instead of serial cargo test --lib", () => {
		const unitStep = nativeCheckAction.runs.steps.find(step => step.name === "cargo test (unit)");
		expect(unitStep).toBeDefined();
		expect(unitStep?.if).toContain("inputs.checks == 'unit'");
		expect(unitStep?.if).toContain("inputs.shard == ''");
		expect(unitStep?.run).toBe('node "$UNIT_SHARD_SCRIPT" "1/1"');
		expect(String(unitStep?.env?.UNIT_SHARD_SCRIPT)).toBe(
			// biome-ignore lint/suspicious/noTemplateCurlyInString: GitHub Actions expression matched literally
			"${{ github.action_path }}/unit-shard.mjs",
		);
	});

	it("executes full-suite binaries without --exact batches when total === 1 and batches with --exact when sharded", () => {
		expect(invocationBatches([], 1)).toEqual([]);
		expect(invocationBatches(["a::one", "b::two"], 1)).toEqual([[]]);

		const sharded = invocationBatches(["a::one", "b::two"], 2);
		expect(sharded).toEqual([["--exact", "a::one", "b::two"]]);

		const many = Array.from(
			{ length: 1000 },
			(_, i) => `crate::module::tests::case_${String(i).padStart(4, "0")}_${"x".repeat(30)}`,
		);
		const batches = invocationBatches(many, 2);
		expect(batches.length).toBeGreaterThan(1);
		for (const batch of batches) {
			expect(batch[0]).toBe("--exact");
			const payload = batch.slice(1);
			expect(payload.reduce((sum, name) => sum + name.length + 3, 0)).toBeLessThanOrEqual(MAX_BATCH_CHARS);
		}
		expect(batches.flatMap(batch => batch.slice(1))).toEqual(many);
	});

	it("runs every agentctl test once from the same executable, including uneven and multi-batch splits", async () => {
		const tests = Array.from({ length: 2327 }, (_, i) => `module::tests::case_${i}_${"x".repeat(60)}`);
		const plans = executionPlans(target, tests, tests, 1, 3);
		expect(plans.map(plan => plan.mine.length)).toEqual([776, 776, 775]);
		for (const plan of plans) {
			expect(plan.target).toBe(target);
			expect(plan.batches.length).toBeGreaterThan(1);
			expect(plan.batches.every(batch => batch[0] === "--exact")).toBe(true);
			expect(plan.batches.flatMap(batch => batch.slice(1))).toEqual(plan.mine);
		}
		expect(plans.flatMap(plan => plan.mine).sort()).toEqual([...tests].sort());
		expect(executionPlans(target, tests, tests, 1, 1).map(plan => plan.batches)).toEqual([[[]]]);
		expect(executionPlans(target, tests, ["one"], 1, 3).map(plan => plan.batches)).toEqual([[["--exact", "one"]]]);
		const results = await runPool(
			plans.map(plan => async () => plan.mine.includes(tests[1])),
			3,
		);
		expect(results).toEqual([false, true, false]);
	});

	it("splits unsharded agentctl legs and the Mac integration core binary (#1406)", () => {
		for (const platform of ["win32", "darwin"] as const) {
			expect(canSplitUnitBinary(platform, "momo_agentctl", false, 1)).toBe(true);
			expect(canSplitUnitBinary(platform, "momo_agentctl", true, 1)).toBe(false);
			expect(canSplitUnitBinary(platform, "momo_agentctl", false, 2)).toBe(false);
			for (const crates of [undefined, "", "momo_agent", "momo_agentctl,momo_core", "!momo_agentctl"])
				expect(canSplitUnitBinary(platform, crates, false, 1)).toBe(false);
		}
		expect(canSplitUnitBinary("linux", "momo_agentctl", false, 1)).toBe(false);
		expect(canSplitUnitBinary("darwin", "momo_core", true, 1)).toBe(true);
		expect(canSplitUnitBinary("darwin", "momo_core", false, 1)).toBe(false);
		expect(canSplitUnitBinary("darwin", "momo_core", true, 2)).toBe(false);
		expect(canSplitUnitBinary("win32", "momo_core", true, 1)).toBe(false);
		expect(canSplitUnitBinary("linux", "momo_core", true, 1)).toBe(false);
	});

	it("shares the Windows agentctl binary without overlapping sidecar process fixtures (#1124)", () => {
		const names = (prefix: string, count: number) =>
			Array.from({ length: count }, (_, i) => `${prefix}::tests::case_${i}_${"x".repeat(60)}`);
		const sidecar = [...names("sidecar", 300), ...names("sidecar::stop", 295)];
		const tests = [...names("agentctl", 1725), ...sidecar].sort();
		const plans = executionPlans(target, tests, tests, 1, 4, "win32");
		expect(plans.map(plan => plan.mine.length)).toEqual([432, 431, 431, 431, 595]);
		expect(plans.at(-1)?.mine).toEqual(sidecar.sort());
		for (const plan of plans) {
			expect(plan.target).toBe(target);
			expect(plan.batches.length).toBeGreaterThan(1);
			for (const [flag, ...batch] of plan.batches) {
				expect(flag).toBe("--exact");
				expect(batch.reduce((sum, name) => sum + name.length + 3, 0)).toBeLessThanOrEqual(MAX_BATCH_CHARS);
			}
		}
		expect(plans.flatMap(plan => plan.batches.flatMap(batch => batch.slice(1))).sort()).toEqual(tests);
		expect(executionPlans(target, tests, tests, 1, 1, "win32").map(plan => plan.batches)).toEqual([[[]]]);
		expect(executionPlans(target, tests, tests, 1, 3, "darwin")).toHaveLength(3);
	});

	it("finishes Windows Home receipts and private tool checks before competing binaries (#1125, #1131)", async () => {
		const home = [
			"agentctl::service::ptc::tests::home_skill_reads_are_step_local_and_never_enter_request_replay",
			"agentctl::service::ptc::tests::private_home_results_chain_without_journaling_content_and_are_revoked_on_replay",
			"agentctl::service::work::skills::home::tests::home_skills_are_scoped_read_only_and_route_between_global_and_builtin",
			...Array.from({ length: 7 }, (_, i) => `agentctl::service::work::tests::home_repo::case_${i}`),
		];
		const tests = [...home, "agentctl::service::ptc::tests::other", "sidecar::one", "sidecar::two"].sort();
		const plans = executionPlans(target, tests, tests, 1, 4, "win32");
		expect(plans[0].batches).toEqual([["--exact", ...home]]);
		expect(plans.flatMap(plan => plan.mine).sort()).toEqual(tests);
		expect(plans.at(-1)?.mine).toEqual(["sidecar::one", "sidecar::two"]);
		let finished = false;
		const results = await runPlans(plans, 4, async plan => {
			if (plan !== plans[0]) {
				expect(finished).toBe(true);
				return false;
			}
			await new Promise<void>(resolve => setImmediate(resolve));
			finished = true;
			return true;
		});
		expect(results).toEqual([true, false, false]);
		expect(executionPlans(target, tests, tests, 1, 4, "darwin")).toHaveLength(4);
		expect(executionPlans(target, tests, tests, 1, 1, "win32").map(plan => plan.batches)).toEqual([[[]]]);
	});

	it("orders HEAVY_FIRST_CRATES first (LPT), then by descending test count without mutating input", () => {
		const makePlan = (name: string, count: number, manifestPath = `/w/crates/${name}/Cargo.toml`) => ({
			target: { name, manifestPath },
			tests: Array.from({ length: count }, (_, i) => `t${i}`),
		});
		const input = [
			makePlan("momo_agent", 615),
			makePlan("momo_base", 564),
			makePlan("momo_core", 585),
			makePlan("momo_agentctl", 1138),
			makePlan("momo_shellenv", 8),
			makePlan("momo_checks", 79),
		];
		const snapshot = input.map(plan => plan.target.name);
		const ordered = orderPlans(input);

		expect(input.map(plan => plan.target.name)).toEqual(snapshot);
		expect(HEAVY_FIRST_CRATES).toEqual(["momo_agentctl", "momo_base"]);
		expect(ordered.map(plan => plan.target.name)).toEqual([
			"momo_agentctl",
			"momo_base",
			"momo_agent",
			"momo_core",
			"momo_checks",
			"momo_shellenv",
		]);
	});
});

describe("streaming workspace unit tests", () => {
	it("rejects an exact filter that silently ran fewer tests, counting ignored and should-panic cases", async () => {
		for (const complete of [false, true]) {
			const child = Object.assign(new EventEmitter(), { stdout: new PassThrough(), stderr: new PassThrough() });
			const log = vi.fn();
			const result = watchBatch(child, "agentctl", ["a", "b", "c"], log, true);
			child.stdout.write("test a - should panic ... ok\ntest b ... ignored, opt-in\n");
			if (complete) child.stdout.write("test c ... \nrunning 1 test\ntest child ... ok\n");
			child.stdout.write(`test result: ok. ${complete ? 2 : 1} passed; 0 failed; 1 ignored; 0 measured;\n`);
			child.stdout.end();
			child.stderr.end();
			child.emit("close", 0);
			expect(await result).toBe(complete ? 0 : 1);
			if (!complete) expect(log).toHaveBeenCalledWith("[agentctl] Expected 3 --exact results, got 2");
		}
	});

	it("streams both pipes before exit and names just the unfinished tests after a stall", async () => {
		vi.useFakeTimers();
		try {
			const child = Object.assign(new EventEmitter(), { stdout: new PassThrough(), stderr: new PassThrough() });
			const lines: string[] = [];
			const status = watchBatch(child, "core", ["a", "b", "c", "stuck"], line => lines.push(line));
			child.stdout.write("test a ... ok\r\ntest b ... ig");
			child.stderr.write("diagnostic\n");
			expect(lines).toEqual(["[core] test a ... ok", "[core] diagnostic"]);
			vi.advanceTimersByTime(55_000);
			child.stdout.write("nored, opt-in\r\ntest c ... FAILED\ntest stuck has been running for over 60 seconds\n");
			vi.advanceTimersByTime(5_000);
			expect(lines.at(-1)).toBe("[core] test stuck has been running for over 60 seconds");
			// A test can run itself in a child that inherits stdout.
			child.stdout.write("test a ... ok\n");
			vi.advanceTimersByTime(55_000);
			expect(lines.slice(-2)).toEqual(["[core] No progress for 60s. Tests without a result (1)", "[core] stuck"]);
			child.stdout.end("test stuck ... ok\n");
			child.stderr.end();
			child.emit("close", 101);
			expect(await status).toBe(101);
			expect(vi.getTimerCount()).toBe(0);
		} finally {
			vi.useRealTimers();
		}
	});

	it("starts tests before the last artifact and keeps all failures", async () => {
		let signalStart!: () => void;
		const started = new Promise<void>(resolve => {
			signalStart = resolve;
		});
		async function* binaries() {
			yield async () => {
				signalStart();
				return "failed";
			};
			await started;
			yield async () => "passed";
		}
		expect(await runPool(binaries(), 2)).toEqual(["failed", "passed"]);
	});

	it("deduplicates streamed compiler artifacts and still rejects missing crates", () => {
		const line = JSON.stringify({
			reason: "compiler-artifact",
			profile: { test: true },
			target: { name: "first" },
			executable: "first",
			manifest_path: "first/Cargo.toml",
		});
		const seen = new Set<string>();
		const targets = [line, line].flatMap(message => discoverTestBinaries(message, seen));
		expect(targets).toHaveLength(1);
		expect(missingLibBinaries(["first/Cargo.toml", "second/Cargo.toml"], targets)).toEqual(["second/Cargo.toml"]);
	});

	it("propagates a late compiler failure after a test starts", async () => {
		async function* binaries() {
			yield async () => true;
			throw new Error("cargo failed");
		}
		await expect(runPool(binaries(), 2)).rejects.toThrow("cargo failed");
	});
});
