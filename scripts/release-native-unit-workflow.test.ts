import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { globSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import { parse } from "yaml";
import {
	buildWrapper,
	compressorUsage,
	crateFilterCoverage,
	discoverTestBinaries,
	includesCrate,
	isLibKind,
	parseCrateFilter,
	parseTestList,
	STAND_IN_SOURCE,
	STAND_IN_TEST,
	stageAgentctl,
	standInList,
	standInPlan,
	unitBuildCommand,
	unitTestLegs,
	windowsAgentctlGroups,
	workspaceLibManifests,
	workspaceLibTargets,
} from "../.github/actions/native-check/unit-shard.mjs";
import { cargoPath, rustcPath } from "./cargo";

// #638: macOS arm64 runs momo-core's unit tests on the integration leg. #706: momo-agentctl's on a unit leg of their
// own and every other lib crate's on a third.

const ROOT = join(import.meta.dirname, "..");
const ACTION_DIR = join(ROOT, ".github/actions/native-check");
const STUB = join(ACTION_DIR, "rustc-stub.rs");
/** A GitHub Actions expression, `${{ inner }}`, as the workflow files spell it. */
const expr = (inner: string) => `\${{ ${inner} }}`;

interface Step {
	id?: string;
	name?: string;
	if?: string;
	uses?: string;
	run?: string;
	with?: Record<string, unknown>;
	env?: Record<string, unknown>;
}

interface MatrixEntry {
	os?: string;
	name?: string;
	checks?: string;
	shard?: string;
	"unit-crates"?: string;
}

interface Job {
	name?: string;
	needs?: string | string[];
	if?: string;
	"runs-on"?: string;
	steps?: Step[];
	outputs?: Record<string, string>;
	strategy?: { "fail-fast"?: boolean; matrix?: { include?: MatrixEntry[]; group?: string } };
}

const releaseWorkflow = parse(readFileSync(join(ROOT, ".github/workflows/release.yml"), "utf8")) as {
	name: string;
	jobs: Record<string, Job>;
};
const action = parse(readFileSync(join(ACTION_DIR, "action.yml"), "utf8")) as {
	inputs: Record<string, { default?: string }>;
	outputs: Record<string, { value: string }>;
	runs: { steps: Step[] };
};
const nativeJob = releaseWorkflow.jobs.native;
const restJob = releaseWorkflow.jobs["native-mac-rest"];
const agentctlBuild = releaseWorkflow.jobs["native-win-agentctl-build"];
const agentctlTests = releaseWorkflow.jobs["native-win-agentctl"];
const compiler = agentctlBuild.steps?.find(item => item.uses === "./.github/actions/native-check");
const nativeMatrix: MatrixEntry[] = [
	...[restJob, nativeJob].flatMap(job => job.strategy?.matrix?.include ?? []),
	{ os: agentctlBuild["runs-on"], ...compiler?.with },
];
const steps = action.runs.steps;
const step = (name: string) => steps.find(item => item.name === name);
const stepIndex = (name: string) => steps.findIndex(item => item.name === name);
const INTEGRATION_UNIT_STEP = `cargo test (unit ${expr("inputs.unit-crates")}, beside bins and integration)`;

describe("release.yml native unit tests split across the macOS legs (#638, #706)", () => {
	it("pins momo_core's unit tests to the integration leg, momo_agentctl's to a leg of their own and the rest to a third", () => {
		const mac = nativeMatrix.filter(entry => String(entry.os).startsWith("macos"));
		// One unit leg built all nine crates' tests and linked momo-agentctl's last, 367-468 s in (9m08s, run 49635843880).
		expect(mac.map(entry => [entry.name, entry.checks, entry["unit-crates"]])).toEqual([
			["macos arm64 unit (remaining crates)", "unit", "!momo_core,momo_agentctl"],
			["macos arm64 unit (agentctl)", "unit", "momo_agentctl"],
			["macos arm64 integration", "integration", "momo_core"],
		]);
		// Linux remains unsplit. ci-workflow.test.ts pins the Windows partition.
		for (const entry of nativeMatrix.filter(item => item.os === "ubuntu-latest"))
			expect(entry["unit-crates"], String(entry.name)).toBeUndefined();
		expect(readFileSync(join(ROOT, "native/momo/crates/core/Cargo.toml"), "utf8")).toMatch(
			/^\[lib\]\nname = "momo_core"$/m,
		);
	});

	it("forwards whole crate groups to native-check without sharding them again", () => {
		expect(restJob.steps).toEqual(nativeJob.steps);
		expect(restJob.needs).toBe("prepare");
		expect(restJob.if).toBe(nativeJob.if);
		expect(restJob["runs-on"]).toBe(expr("matrix.os"));
		expect(restJob.strategy?.["fail-fast"]).toBe(false);
		expect(releaseWorkflow.jobs.publish.needs).toContain("native-mac-rest");
		const check = nativeJob?.steps?.find(item => item.uses === "./.github/actions/native-check");
		expect(nativeMatrix.every(entry => entry.shard === undefined)).toBe(true);
		expect(check?.with).toEqual({
			checks: expr("matrix.checks"),
			"unit-crates": expr("matrix.unit-crates"),
		});
	});

	it("runs every lib crate's unit tests exactly once on each OS", () => {
		const oses = [...new Set(nativeMatrix.map(entry => String(entry.os)))].sort();
		expect(oses).toEqual(["macos-latest", "ubuntu-latest", "windows-latest"]);
		for (const os of oses) {
			const legs = nativeMatrix
				.filter(entry => entry.os === os)
				.map(entry => ({ checks: String(entry.checks), shard: entry.shard, unitCrates: entry["unit-crates"] }));
			expect(crateFilterCoverage(unitTestLegs(legs)), os).toEqual([]);
		}
	});

	it.each([
		["native-mac-clippy", "tests", "clippy-lib-test", ""],
		["native-mac-targets", "targets", "clippy-targets", "native-mac-rest"],
	])("requires %s on its own freed macOS runner before publication", (id, name, checks, donor) => {
		const late = releaseWorkflow.jobs[id];
		expect(late?.name).toBe(`native (macos arm64 clippy (${name}))`);
		expect(late?.["runs-on"]).toBe("macos-latest");
		expect(late?.needs).toEqual(donor ? ["prepare", donor] : "prepare");
		// The lint waits for a runner, independent of the earlier job's verdict.
		if (donor) expect(late?.if).not.toContain(`needs.${donor}.`);
		for (const condition of [
			"!cancelled()",
			"needs.prepare.result == 'success'",
			"needs.prepare.outputs.release == 'true'",
			"needs.prepare.outputs.ci_verified != 'true'",
		])
			expect(late?.if).toContain(condition);
		expect(late?.steps?.find(item => item.uses === "./.github/actions/native-check")?.with).toEqual({ checks });
		expect(nativeMatrix.some(entry => entry.checks?.startsWith("clippy-"))).toBe(false);
		const publish = releaseWorkflow.jobs.publish;
		expect(publish?.needs).toContain(id);
		for (const result of ["skipped", "success"]) {
			expect(publish?.if).toContain(
				`needs.native.result == '${result}' && needs.native-mac-clippy.result == '${result}' && needs.native-mac-targets.result == '${result}' && needs.native-mac-rest.result == '${result}'`,
			);
		}
	});

	it("leaves each macOS unit leg only the libs its own tests link (the workspace's real crate graph)", () => {
		const graph = workspaceGraph();
		const plan = (name: string) => {
			const filter = parseCrateFilter(nativeMatrix.find(entry => entry.name === name)?.["unit-crates"]);
			if (!filter) throw new Error(`${name} has no unit-crates`);
			return standInPlan(graph, filter, { libs: true });
		};
		const names = (libs: { name: string }[]) => libs.map(lib => lib.name).sort();
		const agentctl = plan("macos arm64 unit (agentctl)");
		expect(names(agentctl.run)).toEqual(["momo_agentctl"]);
		expect(names(agentctl.stubLibs)).toEqual(["momo_agentctl"]);
		const rest = plan("macos arm64 unit (remaining crates)");
		expect(names(rest.stubTests)).toEqual(["momo_agentctl", "momo_core"]);
		// Once a remaining crate's tests link momo-agent, that leg builds its 117k-line lib again: rebalance the legs.
		expect(names(rest.stubLibs)).toEqual(["momo_agent", "momo_agentctl"]);
	});
});

describe("Windows agentctl release tests (#1134)", () => {
	it("requires this build and its full matrix, with the same verified-CI exception as native", () => {
		const publish = releaseWorkflow.jobs.publish;
		expect(agentctlBuild).toMatchObject({ needs: "prepare", if: nativeJob.if, "runs-on": "windows-latest" });
		expect(compiler).toMatchObject({
			id: "compile",
			with: { checks: "unit", "unit-crates": "momo_agentctl", "export-agentctl": "true" },
		});
		expect(action.inputs["export-agentctl"].default).toBe("false");
		for (const key of ["sha256", "groups"]) {
			expect(action.outputs[key].value).toBe(expr(`steps.unit.outputs.${key}`));
			expect(agentctlBuild.outputs?.[key]).toBe(expr(`steps.compile.outputs.${key}`));
		}
		expect(agentctlTests.strategy).toEqual({
			"fail-fast": false,
			matrix: { group: expr("fromJSON(needs.native-win-agentctl-build.outputs.groups)") },
		});
		for (const job of ["native-win-agentctl-build", "native-win-agentctl"]) expect(publish.needs).toContain(job);
		for (const result of ["skipped", "success"]) {
			expect(publish.if).toContain(
				`needs.native-mac-rest.result == '${result}' && needs.native-win-agentctl-build.result == '${result}' && needs.native-win-agentctl.result == '${result}'`,
			);
		}
	});

	it("hands off one digest-bound binary within the run, including on selective reruns", () => {
		const upload = agentctlBuild.steps?.find(item => item.uses?.startsWith("actions/upload-artifact@"));
		const download = agentctlTests.steps?.find(item => item.uses === "./.github/actions/run-artifact");
		const hash = expr("needs.native-win-agentctl-build.outputs.sha256");
		expect(upload?.with).toMatchObject({
			name: `windows-agentctl-tests-${expr("steps.compile.outputs.sha256")}`,
			path: `${expr("runner.temp")}/momo_agentctl.exe`,
			"if-no-files-found": "error",
			"retention-days": 1,
			overwrite: true,
		});
		expect(download?.with).toEqual({ name: `windows-agentctl-tests-${hash}`, path: expr("runner.temp") });
		const run = agentctlTests.steps?.find(item => item.run?.includes("--run-agentctl"));
		expect(run?.env).toMatchObject({ AGENTCTL_SHA256: hash, GROUP: expr("matrix.group") });
		expect(run?.run).toContain('unit-shard.mjs --run-agentctl "$GROUP"');
		expect(run?.if).toBeUndefined();
		expect(agentctlTests.steps?.find(item => item.run?.includes("RUSTUP_TOOLCHAIN"))?.if).toBe(
			"startsWith(matrix.group, 'receipts-')",
		);
	});

	it("only snapshots the Windows test crate's incremental state after restoring dependencies", () => {
		const cache = step("Reuse Windows agentctl test compiler work");
		expect(cache?.id).toBe("windows-agentctl-incremental");
		expect(cache?.uses).toBe("./.github/actions/restore-compiler-state");
		expect(cache?.if).toBe(
			"github.workflow == 'release' && github.ref == 'refs/heads/main' && runner.os == 'Windows' && " +
				"inputs.checks == 'unit' && inputs.unit-crates == 'momo_agentctl' && " +
				"inputs.shard == '' && inputs.export-agentctl == 'true'",
		);
		expect(cache?.with).toEqual({
			profile: "debug",
			name: "windows-agentctl",
			"legacy-path": "native/momo/target/debug/incremental/momo_agentctl-*",
			"legacy-key": `windows-agentctl-test-incremental-v1-${expr("runner.arch")}-${expr(
				"hashFiles('native/momo/rust-toolchain.toml', 'native/momo/Cargo.toml', 'native/momo/Cargo.lock', 'native/momo/.cargo/config.toml')",
			)}`,
		});
		const index = stepIndex("Reuse Windows agentctl test compiler work");
		expect(index).toBeGreaterThan(steps.findIndex(item => item.id === "toolchain"));
		expect(index).toBeLessThan(stepIndex("cargo test (unit)"));
		expect(step("cargo test (unit)")).toMatchObject({
			id: "unit",
			env: {
				NATIVE_EXPORT_AGENTCTL: expr("inputs.export-agentctl"),
				NATIVE_AGENTCTL_INCREMENTAL: expr(`steps.${cache?.id}.outcome == 'success'`),
			},
		});
		const env = {
			CI: "true",
			GITHUB_ACTIONS: "true",
			CARGO_INCREMENTAL: "0",
			CARGO_BUILD_INCREMENTAL: "false",
			RUSTC_WRAPPER: "stand-in",
		};
		const plain = unitBuildCommand(["--lib"], env);
		const cached = unitBuildCommand(["--lib"], { ...env, NATIVE_AGENTCTL_INCREMENTAL: "true" });
		expect(plain.env.CI).toBe("true");
		expect(plain.env.CARGO_INCREMENTAL).toBe("0");
		expect(plain.env.CARGO_BUILD_INCREMENTAL).toBe("false");
		expect(plain.args).not.toContain("--config");
		expect(cached.env.CI).toBeUndefined();
		expect(cached.env.GITHUB_ACTIONS).toBe("true");
		expect(cached.env.CARGO_INCREMENTAL).toBeUndefined();
		expect(cached.env.CARGO_BUILD_INCREMENTAL).toBeUndefined();
		expect(cached.env.RUSTC_WRAPPER).toBe(env.RUSTC_WRAPPER);
		expect(cached.args).toEqual([
			...plain.args,
			"--config",
			'env.CI="true"',
			"--config",
			"profile.test.incremental=false",
			"--config",
			"profile.test.package.momo-agentctl.incremental=true",
		]);
	});

	it.each(["Windows", "Mac"])("writes the selected %s snapshots while rustc and build scripts see CI", platform => {
		const cwd = realpathSync(mkdtempSync(join(tmpdir(), "agentctl-incremental-")));
		try {
			const root = join(cwd, "native/momo");
			mkdirSync(root, { recursive: true });
			writeFileSync(
				join(root, "Cargo.toml"),
				'[workspace]\nmembers = ["agentctl", "base", "core"]\nresolver = "3"\n',
			);
			for (const name of ["agentctl", "base", "core"]) {
				const dir = join(root, name);
				mkdirSync(join(dir, "src"), { recursive: true });
				writeFileSync(
					join(dir, "Cargo.toml"),
					`[package]\nname = "momo-${name}"\nversion = "0.1.0"\nedition = "2024"\n`,
				);
				writeFileSync(join(dir, "src/lib.rs"), 'const _: &str = env!("CI");\n');
			}
			writeFileSync(
				join(root, "agentctl/build.rs"),
				'fn main() { assert_eq!(std::env::var("CI").unwrap(), "true"); }\n',
			);
			const cargo = cargoPath() ?? "cargo";
			const { args, env } = unitBuildCommand(["--lib"], {
				...process.env,
				RUSTC: rustcPath(cargo),
				CARGO_TARGET_DIR: join(root, "target"),
				CARGO_NET_OFFLINE: "true",
				CI: "true",
				...(platform === "Windows"
					? { CARGO_INCREMENTAL: "0", NATIVE_AGENTCTL_INCREMENTAL: "true" }
					: {
							CARGO_INCREMENTAL: "1",
							NATIVE_MAC_TEST_BUILD: "1",
							RUSTC_WRAPPER: buildWrapper(cwd, rustcPath(cargo)),
						}),
			});
			execFileSync(cargo, ["generate-lockfile"], { cwd: root, env });
			execFileSync(cargo, args, { cwd: root, env, stdio: "pipe" });
			const snapshots = "native/momo/target/debug/incremental";
			const agentctl = step("Reuse Windows agentctl test compiler work")?.with?.["legacy-path"];
			if (platform === "Windows") {
				expect(globSync(`${agentctl}/s-*/dep-graph.bin`, { cwd })).toHaveLength(1);
				expect(globSync(`${snapshots}/momo_base-*`, { cwd })).toEqual([]);
			} else {
				expect(globSync(`${snapshots}/momo_base-*/s-*/dep-graph.bin`, { cwd })).toHaveLength(1);
				expect(globSync(`${snapshots}/momo_agentctl-*/s-*/dep-graph.bin`, { cwd })).toHaveLength(1);
			}
			expect(globSync(`${snapshots}/momo_core-*`, { cwd })).toEqual([]);
		} finally {
			rmSync(cwd, { recursive: true, force: true });
		}
	});

	it("partitions every name once, with isolated receipts, Home, sidecar and a catch-all", () => {
		const cases = (prefix: string, count: number) => Array.from({ length: count }, (_, i) => `${prefix}::case_${i}`);
		const receipts = [
			...cases("agentctl::service::work::tests::home_repo", 15),
			"agentctl::service::ptc::tests::private_home_example",
			"agentctl::service::ptc::tests::home_skill_reads_example",
		];
		const home = cases("agentctl::service::home_repo::documents::tests", 68);
		const sidecar = cases("sidecar::tests", 606);
		const other = [...cases("new_module", 1695), "agentctl::service::ptc::tests::other"];
		const tests = [...receipts, ...home, ...sidecar, ...other].sort();
		const groups = windowsAgentctlGroups({ tests, complete: true });
		expect(tests).toHaveLength(2387);
		expect([...groups.values()].flat().sort()).toEqual(tests);
		expect(groups.get("sidecar-1")).toEqual(sidecar.sort());
		for (const [kind, names] of Object.entries({ receipts, home, other })) {
			const parts = [...groups].filter(([id]) => id.startsWith(`${kind}-`)).map(([, part]) => part);
			expect(parts).toHaveLength(3);
			expect(parts.flat().sort()).toEqual(names.sort());
			expect(Math.max(...parts.map(part => part.length))).toBe(Math.ceil(names.length / parts.length));
		}
		expect([...windowsAgentctlGroups({ tests: ["new"], complete: true })]).toEqual([["other-1", ["new"]]]);
		for (const names of [[], ["name", "name"], [STAND_IN_TEST]]) {
			expect(() => windowsAgentctlGroups({ tests: names, complete: true })).toThrow();
		}
		expect(() => windowsAgentctlGroups({ tests, complete: false })).toThrow();
	});

	it("stages and runs real libtest cases and refuses a bad digest, missing group or failing test", async () => {
		const dir = realpathSync(mkdtempSync(join(tmpdir(), "agentctl test group ")));
		try {
			const binary = join(dir, "fixture.exe");
			const output = join(dir, "outputs");
			const source = join(dir, "fixture.rs");
			const cargo = cargoPath();
			mkdirSync(join(dir, "crates/agentctl"), { recursive: true });
			writeFileSync(
				source,
				`
				#[test] fn passes() {
					assert_eq!(std::env::current_dir().unwrap(), std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()));
				}
				mod sidecar { #[test] fn fails() { panic!("detect this failure"); } }
			`,
			);
			execFileSync(cargo ? rustcPath(cargo) : "rustc", ["--test", source, "-o", binary]);
			const tests = parseTestList(execFileSync(binary, ["--list", "--format", "terse"], { encoding: "utf8" }));
			await stageAgentctl(binary, { tests, complete: true }, dir, output);
			const hash = createHash("sha256").update(readFileSync(binary)).digest("hex");
			expect(readFileSync(output, "utf8")).toBe(`sha256=${hash}\ngroups=["other-1","sidecar-1"]\n`);
			const run = (group: string, digest = hash) =>
				spawnSync(process.execPath, [join(ACTION_DIR, "unit-shard.mjs"), "--run-agentctl", group], {
					cwd: dir,
					env: { ...process.env, RUNNER_TEMP: dir, AGENTCTL_SHA256: digest },
					encoding: "utf8",
				});
			const pass = run("other-1");
			expect(pass.status, pass.stderr).toBe(0);
			expect(pass.stdout).toContain("1 passed; 0 failed");
			expect(pass.stdout).not.toContain("sidecar::fails");
			for (const [group, digest, message] of [
				["other-1", "wrong", "digest mismatch"],
				["other-2", hash, "Unknown agentctl group"],
				["sidecar-1", hash, "agentctl group failed"],
			]) {
				const failed = run(group, digest);
				expect(failed.status).not.toBe(0);
				expect(failed.stderr).toContain(message);
			}
		} finally {
			rmSync(dir, { recursive: true, force: true });
		}
	});
});

/** `cargo metadata` of native/momo with its workspace edges as `resolve` (from `--no-deps`, offline: no registry). */
function workspaceGraph() {
	const metadata = JSON.parse(
		execFileSync(
			cargoPath() ?? "cargo",
			["metadata", "--no-deps", "--format-version", "1", "--manifest-path", join(ROOT, "native/momo/Cargo.toml")],
			{ encoding: "utf8" },
		),
	) as {
		packages: { id: string; name: string; dependencies: { name: string; kind: string | null }[] }[];
	};
	const ids = new Map(metadata.packages.map(pkg => [pkg.name, pkg.id]));
	const nodes = metadata.packages.map(pkg => ({
		id: pkg.id,
		// Every platform's dependencies: more edges only keep more libs real.
		deps: pkg.dependencies
			.filter(dep => ids.has(dep.name))
			.map(dep => ({ pkg: ids.get(dep.name), dep_kinds: [{ kind: dep.kind }] })),
	}));
	return JSON.stringify({ ...metadata, resolve: { nodes } });
}

describe("native-check action: unit-crates (#638)", () => {
	it("defaults unit-crates to every lib crate and forwards it to both unit steps", () => {
		expect(action.inputs["unit-crates"]?.default).toBe("");
		for (const name of ["cargo test (unit)", `cargo test (unit shard ${expr("inputs.shard")})`])
			expect(step(name)?.env?.NATIVE_UNIT_CRATES, name).toBe(expr("inputs.unit-crates"));
	});

	it("builds the integration leg's unit tests in one graph with the bins and integration tests, before they run", () => {
		const unit = step(INTEGRATION_UNIT_STEP);
		expect(unit).toBeDefined();
		for (const condition of [
			"!cancelled()",
			"steps.toolchain.outcome == 'success'",
			"inputs.checks == 'integration'",
			"inputs.unit-crates != ''",
		])
			expect(unit?.if).toContain(condition);
		expect(unit?.env).toEqual({
			UNIT_SHARD_SCRIPT: `${expr("github.action_path")}/unit-shard.mjs`,
			NATIVE_UNIT_CRATES: expr("inputs.unit-crates"),
			NATIVE_UNIT_WITH_INTEGRATION: "1",
		});
		expect(unit?.run).toBe('node "$UNIT_SHARD_SCRIPT" "1/1"');
		const integration = stepIndex("cargo test (bins and integration)");
		expect(stepIndex(INTEGRATION_UNIT_STEP)).toBe(integration - 1);
		expect(step("cargo test (bins and integration)")?.run).toBe("cargo test --locked --workspace --bins --test '*'");
		expect(step("cargo test (doc)")?.run).toBe("cargo test --locked --workspace --doc");
		const source = readFileSync(join(ACTION_DIR, "unit-shard.mjs"), "utf8");
		expect(source).toContain('const selection = withIntegration ? ["--lib", "--bins", "--test", "*"] : ["--lib"];');
		expect(source).toContain('"test", "--locked", "--workspace", ...selection, "--no-run"');
	});

	it("caches only rustc state for the three Mac release test builds and still runs every test", () => {
		const cache = step("Reuse Mac test compiler work");
		expect(releaseWorkflow.name).toBe("release");
		expect(cache?.id).toBe("mac-incremental");
		const groups = [nativeJob, restJob].flatMap(
			(job, index) =>
				job.strategy?.matrix?.include
					?.filter(entry => entry.os === "macos-latest")
					.map(entry => [index, entry.checks]) ?? [],
		);
		expect(groups).toEqual([
			[0, "unit"],
			[0, "integration"],
			[1, "unit"],
		]);
		expect(cache?.uses).toBe("./.github/actions/restore-compiler-state");
		expect(cache?.if).toBe(
			"github.workflow == 'release' && github.ref == 'refs/heads/main' && runner.os == 'macOS' && " +
				"inputs.shard == '' && ((inputs.checks == 'unit' && inputs.unit-crates != '') || " +
				"(inputs.checks == 'integration' && inputs.unit-crates == 'momo_core'))",
		);
		const prefix = `mac-test-incremental-v2-${expr("runner.arch")}-${expr("github.job")}-${expr("inputs.checks")}-${expr(
			"hashFiles('native/momo/rust-toolchain.toml', 'native/momo/Cargo.toml', 'native/momo/Cargo.lock', 'native/momo/.cargo/config.toml')",
		)}-`;
		expect(cache?.with).toEqual({
			name: `${expr("github.job")}-${expr("inputs.checks")}`,
			profile: "debug",
			"legacy-key": prefix + expr("hashFiles('native/momo/crates/base/src/**/*.rs')"),
		});
		const enable = "Enable incremental test builds";
		expect(step(enable)).toMatchObject({
			if: "steps.mac-incremental.outcome == 'success' || steps.windows-integration.outcome == 'success'",
			run: 'echo "CARGO_INCREMENTAL=1" >> "$GITHUB_ENV"\nif [[ "$RUNNER_OS" == macOS ]]; then echo "NATIVE_MAC_TEST_BUILD=1" >> "$GITHUB_ENV"; fi\n',
		});
		const toolchain = steps.findIndex(item => item.uses === "./.github/actions/native-toolchain");
		expect(toolchain).toBeGreaterThan(-1);
		expect(stepIndex("Reuse Mac test compiler work")).toBeGreaterThan(toolchain);
		expect(stepIndex(enable)).toBeGreaterThan(stepIndex("Reuse Mac test compiler work"));
		for (const item of steps.filter(item => item.name?.startsWith("cargo test"))) {
			expect(steps.indexOf(item)).toBeGreaterThan(stepIndex(enable));
			expect(item.if).not.toMatch(/cache|incremental/);
		}
	});

	it("keeps the Windows integration profile through docs and refreshes only compiled main snapshots", () => {
		const name = "Reuse Windows integration compiler work";
		expect(step(name)).toMatchObject({
			id: "windows-integration",
			if:
				"github.workflow == 'release' && github.ref == 'refs/heads/main' && runner.os == 'Windows' && " +
				"inputs.checks == 'integration' && inputs.unit-crates == 'momo_core' && inputs.shard == ''",
			uses: "./.github/actions/restore-compiler-state",
			with: { name: "windows-integration", profile: "debug" },
		});
		expect(stepIndex(name)).toBeLessThan(stepIndex("Enable incremental test builds"));
		const save = "Save Windows integration compiler work";
		expect(stepIndex(save)).toBeGreaterThan(stepIndex("cargo test (doc)"));
		expect(step(save)).toMatchObject({
			if:
				"!cancelled() && steps.windows-integration.outputs.key != '' && " +
				"steps.integration-unit.outputs.compiled == 'true' && " +
				"(failure() || steps.windows-integration.outputs.same-source != 'true')",
			uses: "./.github/actions/save-compiler-state",
			with: { profile: "debug", key: expr("steps.windows-integration.outputs.key") },
		});
	});

	it("saves Mac compiler artifacts even after test failures, only if the compile finished", () => {
		expect(step("cargo test (unit)")?.id).toBe("unit");
		expect(step("cargo test (unit)")?.env?.NATIVE_MAC_PREPACK).toBe(
			expr(
				"steps.mac-incremental.outputs.key != '' && steps.mac-incremental.outputs.same-source != 'true' && inputs.unit-crates == 'momo_agentctl'",
			),
		);
		expect(step(INTEGRATION_UNIT_STEP)?.id).toBe("integration-unit");
		expect(step("Save Mac test compiler work")).toMatchObject({
			if:
				"!cancelled() && steps.mac-incremental.outputs.key != '' && " +
				"(steps.unit.outputs.compiled == 'true' || steps.integration-unit.outputs.compiled == 'true') && " +
				"(failure() || steps.mac-incremental.outputs.same-source != 'true')",
			uses: "./.github/actions/save-compiler-state",
			with: { profile: "debug", key: expr("steps.mac-incremental.outputs.key") },
		});
		expect(stepIndex("Save Mac test compiler work")).toBeGreaterThan(stepIndex("cargo test (doc)"));
	});

	it("distinguishes failed tests from failed compilation without hiding either failure", () => {
		const cwd = realpathSync(mkdtempSync(join(tmpdir(), "mac-compile-result-")));
		try {
			const cargo = cargoPath() ?? "cargo";
			const output = join(cwd, "outputs");
			const env = {
				...process.env,
				CARGO_NET_OFFLINE: "true",
				CARGO_TARGET_DIR: join(cwd, "target"),
				RUSTC: rustcPath(cargo),
				CARGO_INCREMENTAL: "1",
				NATIVE_MAC_PREPACK: "true",
				RUNNER_TEMP: cwd,
				GITHUB_OUTPUT: output,
			};
			writeFileSync(
				join(cwd, "Cargo.toml"),
				'[package]\nname = "fixture"\nversion = "0.1.0"\n[lib]\npath = "lib.rs"\n',
			);
			const source = join(cwd, "lib.rs");
			writeFileSync(source, '#[test] fn broken() { panic!("intentional failure"); }');
			execFileSync(cargo, ["generate-lockfile"], { cwd, env });
			const run = (status = 1, temp = cwd) => {
				writeFileSync(output, "");
				const child = spawnSync(process.execPath, [join(ACTION_DIR, "unit-shard.mjs"), "1/1"], {
					cwd,
					env: { ...env, RUNNER_TEMP: temp },
					encoding: "utf8",
				});
				expect(child.status, child.stderr).toBe(status);
				if (temp !== cwd) expect(child.stderr).toContain("background packing failed");
				return readFileSync(output, "utf8");
			};
			expect(run()).toBe("compiled=true\n");
			const archive = join(cwd, "incremental.tar.zst");
			expect(statSync(archive).size).toBeGreaterThan(0);
			rmSync(archive);
			// A missing pack directory must not turn a passing test into a failed job.
			writeFileSync(source, "#[test] fn passes() {}");
			expect(run(0, join(cwd, "missing"))).toBe("compiled=true\n");
			writeFileSync(source, 'compile_error!("broken build");');
			expect(run()).toBe("");
			expect(globSync("incremental.tar.zst", { cwd })).toEqual([]);
		} finally {
			rmSync(cwd, { recursive: true, force: true });
		}
	});

	it("refreshes Windows compiler state after Cargo and before rust-cache cleanup", () => {
		const name = "Save Windows agentctl test compiler work";
		expect(step(name)).toMatchObject({
			if: "steps.windows-agentctl-incremental.outputs.key != '' && steps.windows-agentctl-incremental.outputs.same-source != 'true'",
			uses: "./.github/actions/save-compiler-state",
			with: { profile: "debug", key: expr("steps.windows-agentctl-incremental.outputs.key") },
		});
		expect(stepIndex(name)).toBeGreaterThan(stepIndex("cargo test (unit)"));
	});

	it("keeps the fast CI profiles and the split clippy/test caches", () => {
		const profiles = step("Configure fast CI Cargo profiles")?.run ?? "";
		for (const line of [
			'echo "CARGO_INCREMENTAL=0"',
			'echo "CARGO_PROFILE_DEV_DEBUG=0"',
			'echo "CARGO_PROFILE_TEST_DEBUG=0"',
			'echo "CARGO_PROFILE_DEV_SPLIT_DEBUGINFO=off"',
			'echo "CARGO_PROFILE_TEST_SPLIT_DEBUGINFO=off"',
		])
			expect(profiles).toContain(line);
		expect(steps.find(item => item.uses === "./.github/actions/native-toolchain")?.with?.["shared-key"]).toBe(
			expr("startsWith(inputs.checks, 'clippy') && 'native-check-clippy-debug0' || 'native-check-test-debug0'"),
		);
	});
});

describe("unit-shard.mjs crate filters (#638)", () => {
	it("parses unit-crates", () => {
		for (const spec of [undefined, "", "  "]) expect(parseCrateFilter(spec)).toBeNull();
		expect(parseCrateFilter("momo_core")).toEqual({ exclude: false, names: ["momo_core"] });
		expect(parseCrateFilter("!momo_core")).toEqual({ exclude: true, names: ["momo_core"] });
		expect(parseCrateFilter(" momo_b, momo_a,momo_b ")).toEqual({ exclude: false, names: ["momo_a", "momo_b"] });
		for (const spec of ["momo-core", "!", "a,,b", "!!a", "a b"])
			expect(() => parseCrateFilter(spec), spec).toThrow("Invalid native-check unit-crates");
	});

	it("selects crates", () => {
		expect(includesCrate(null, "momo_core")).toBe(true);
		expect(includesCrate(parseCrateFilter("momo_core"), "momo_core")).toBe(true);
		expect(includesCrate(parseCrateFilter("momo_core"), "momo_base")).toBe(false);
		expect(includesCrate(parseCrateFilter("!momo_core"), "momo_core")).toBe(false);
		expect(includesCrate(parseCrateFilter("!momo_core"), "momo_base")).toBe(true);
	});

	it("reports each crate a set of legs would skip or run twice", () => {
		const f = parseCrateFilter;
		expect(crateFilterCoverage([null])).toEqual([]);
		expect(crateFilterCoverage([f("!momo_core"), f("momo_core")])).toEqual([]);
		expect(crateFilterCoverage([f("!a,b"), f("a"), f("b")])).toEqual([]);
		expect(crateFilterCoverage([f("!momo_core")])).toEqual([{ name: "momo_core", legs: 0 }]);
		expect(crateFilterCoverage([f("momo_core")])).toEqual([{ name: "(any other crate)", legs: 0 }]);
		expect(crateFilterCoverage([f("!momo_core"), null])).toEqual([{ name: "(any other crate)", legs: 2 }]);
		expect(crateFilterCoverage([f("momo_core"), null])).toEqual([{ name: "momo_core", legs: 2 }]);
		expect(crateFilterCoverage([])).toEqual([{ name: "(any other crate)", legs: 0 }]);
	});

	it("counts each leg's unit-test run, a full shard set once", () => {
		const f = parseCrateFilter;
		expect(
			unitTestLegs([
				{ checks: "clippy" },
				{ checks: "unit", shard: "2/2" },
				{ checks: "unit", shard: "1/2" },
				{ checks: "integration" },
				{ checks: "clippy-lib-test", unitCrates: "momo_core" },
			]),
		).toEqual([null]);
		expect(
			unitTestLegs([
				{ checks: "unit", unitCrates: "!momo_core" },
				{ checks: "integration", unitCrates: "momo_core" },
				{ checks: "all" },
			]),
		).toEqual([f("!momo_core"), f("momo_core"), null]);
		expect(() => unitTestLegs([{ checks: "unit", shard: "1/2" }])).toThrow("are 1 of 2");
		expect(() =>
			unitTestLegs([
				{ checks: "unit", shard: "1/2" },
				{ checks: "unit", shard: "1/2" },
			]),
		).toThrow("are 1, 1 of 2");
	});
});

/** A `cargo metadata` shaped like the workspace: checks -build-> base -> remote; agentctl (dev: remote) -> core. */
function fixtureMetadata() {
	const lib = (crate: string, extra: Record<string, unknown> = {}) => ({
		id: `path+file:///w/crates/${crate}#0.1.0`,
		name: `momo-${crate}`,
		manifest_path: `/w/crates/${crate}/Cargo.toml`,
		targets: [{ name: `momo_${crate}`, kind: ["lib"], src_path: `/w/crates/${crate}/src/lib.rs`, ...extra }],
	});
	const id = (crate: string) => `path+file:///w/crates/${crate}#0.1.0`;
	const dep = (crate: string, kind: string | null = null) => ({ pkg: id(crate), dep_kinds: [{ kind }] });
	const packages = [
		lib("base"),
		lib("checks"),
		lib("remote"),
		lib("agentctl"),
		lib("shellenv"),
		lib("core"),
		lib("notest", { test: false }),
		{
			id: id("cli"),
			name: "momo-cli",
			manifest_path: "/w/crates/cli/Cargo.toml",
			targets: [{ name: "momo", kind: ["bin"], src_path: "/w/crates/cli/src/main.rs" }],
		},
		{
			id: "registry+https://github.com/rust-lang/crates.io-index#serde@1.0.0",
			name: "serde",
			manifest_path: "/r/serde/Cargo.toml",
			targets: [{ name: "serde", kind: ["lib"], src_path: "/r/serde/src/lib.rs" }],
		},
	];
	const nodes = [
		{ id: id("base"), deps: [dep("checks", "build"), { pkg: packages[8]?.id, dep_kinds: [{ kind: null }] }] },
		{ id: id("checks"), deps: [] },
		{ id: id("remote"), deps: [dep("base"), dep("shellenv", "dev")] },
		{ id: id("agentctl"), deps: [dep("base"), dep("remote", "dev")] },
		{ id: id("shellenv"), deps: [] },
		{ id: id("core"), deps: [dep("agentctl"), dep("base"), dep("shellenv")] },
		{ id: id("notest"), deps: [] },
		{ id: id("cli"), deps: [dep("core")] },
	];
	return JSON.stringify({
		packages,
		workspace_members: packages.slice(0, 8).map(pkg => pkg.id),
		resolve: { nodes },
	});
}

describe("unit-shard.mjs stand-in plan (#638)", () => {
	const metadata = fixtureMetadata();
	const names = (libs: { name: string }[]) => libs.map(lib => lib.name).sort();

	it("lists the workspace's testable lib targets", () => {
		expect(names(workspaceLibTargets(metadata))).toEqual([
			"momo_agentctl",
			"momo_base",
			"momo_checks",
			"momo_core",
			"momo_remote",
			"momo_shellenv",
		]);
		expect(workspaceLibManifests(metadata)).toEqual(
			workspaceLibTargets(metadata)
				.map(lib => lib.manifestPath)
				.sort(),
		);
		for (const kind of ["lib", "rlib", "cdylib", "staticlib", "dylib"]) expect(isLibKind(kind), kind).toBe(true);
		for (const kind of ["bin", "test", "bench", "example", "custom-build"]) expect(isLibKind(kind), kind).toBe(false);
	});

	it("stubs the other crates' unit tests and, in a --lib build, the libs only they link", () => {
		const plan = standInPlan(metadata, { exclude: true, names: ["momo_core"] }, { libs: true });
		expect(names(plan.run)).toEqual(["momo_agentctl", "momo_base", "momo_checks", "momo_remote", "momo_shellenv"]);
		expect(names(plan.stubTests)).toEqual(["momo_core"]);
		// momo_core's tests alone link agentctl; remote's unit tests link shellenv (a dev-dependency), so it stays.
		expect(names(plan.stubLibs)).toEqual(["momo_agentctl"]);
	});

	it("keeps a lib a remaining unit test links through a dev-dependency, but not a dependency's dev-dependencies", () => {
		const plan = standInPlan(metadata, { exclude: false, names: ["momo_agentctl"] }, { libs: true });
		expect(names(plan.run)).toEqual(["momo_agentctl"]);
		expect(names(plan.stubTests)).toEqual(["momo_base", "momo_checks", "momo_core", "momo_remote", "momo_shellenv"]);
		expect(names(plan.stubLibs)).toEqual(["momo_agentctl", "momo_shellenv"]);
	});

	it("keeps every lib beside bins and integration tests", () => {
		const noDeps = JSON.stringify({ ...JSON.parse(metadata), resolve: null });
		const plan = standInPlan(noDeps, { exclude: false, names: ["momo_core"] }, { libs: false });
		expect(names(plan.run)).toEqual(["momo_core"]);
		expect(names(plan.stubTests)).toEqual([
			"momo_agentctl",
			"momo_base",
			"momo_checks",
			"momo_remote",
			"momo_shellenv",
		]);
		expect(plan.stubLibs).toEqual([]);
	});

	it("rejects a filter naming no workspace lib crate, or leaving none", () => {
		expect(() => standInPlan(metadata, { exclude: true, names: ["momo_cor"] }, { libs: true })).toThrow(
			"names no workspace lib crate: momo_cor",
		);
		expect(() => standInPlan(metadata, { exclude: false, names: ["momo"] }, { libs: false })).toThrow(
			"names no workspace lib crate: momo",
		);
		const all = names(workspaceLibTargets(metadata));
		expect(() => standInPlan(metadata, { exclude: true, names: all }, { libs: true })).toThrow(
			"leaves no lib crate to test",
		);
	});

	it("lists sources for the native wrapper with the host path separator", () => {
		expect(standInList([])).toBe("");
		expect(standInList([{ srcPath: "/w/a/src/lib.rs" }, { srcPath: "/w/b/src/lib.rs" }])).toBe(
			`/w/a/src/lib.rs${delimiter}/w/b/src/lib.rs`,
		);
	});

	it("marks a stand-in with one test and records each test binary's target kinds", () => {
		expect(STAND_IN_TEST).toBe("native_check_stand_in");
		expect(STAND_IN_SOURCE).toContain(`#[test]\nfn ${STAND_IN_TEST}() {}`);
		const artifact = (name: string, kind: string[]) =>
			JSON.stringify({
				reason: "compiler-artifact",
				profile: { test: true },
				executable: `/t/${name}`,
				manifest_path: "/w/crates/core/Cargo.toml",
				target: { name, kind },
			});
		const found = discoverTestBinaries([artifact("momo_core", ["lib"]), artifact("smoke", ["test"])].join("\n"));
		expect(found.map(target => [target.name, target.kinds])).toEqual([
			["momo_core", ["lib"]],
			["smoke", ["test"]],
		]);
	});
});

describe("unit-shard.mjs memory readout (#706)", () => {
	it("reads the compressor from macOS vm_stat, since hosted macOS runners have no swap", () => {
		const vmStat = [
			"Mach Virtual Memory Statistics: (page size of 16384 bytes)",
			"Pages free:                                3712.",
			"Pages occupied by compressor:            131072.",
			"Decompressions:                          912345.",
			"Compressions:                           1234567.",
			"Swapins:                                      0.",
			"Swapouts:                                     0.",
		].join("\n");
		expect(compressorUsage(vmStat)).toEqual({ bytes: 2 * 2 ** 30, compressions: 1234567, decompressions: 912345 });
		expect(compressorUsage(vmStat.replace("Decompressions", "Other"))).toBeNull();
		expect(compressorUsage("")).toBeNull();
	});
});

describe("native rustc wrapper (#638, #656)", () => {
	const dir = realpathSync(mkdtempSync(join(tmpdir(), "rustc-stub-test-")));
	afterAll(() => rmSync(dir, { recursive: true, force: true }));
	const cargo = cargoPath();
	const wrapper = buildWrapper(dir, cargo ? rustcPath(cargo) : "rustc");
	const rustc = join(dir, "fake rustc.cjs");
	writeFileSync(rustc, 'console.log(process.argv.slice(2).join("\\n")); process.exitCode = 3;');
	mkdirSync(join(dir, "crates/core/src"), { recursive: true });
	mkdirSync(join(dir, "crates/base/src"), { recursive: true });
	const core = join(dir, "crates/core/src/lib.rs");
	const base = join(dir, "crates/base/src/lib.rs");
	writeFileSync(core, "");
	writeFileSync(base, "");
	const standIn = join(dir, "stand_in.rs");
	const env = (extra: Record<string, string>) => ({
		...process.env,
		NATIVE_UNIT_STUB_TESTS: standInList([{ srcPath: core }]),
		NATIVE_UNIT_STUB_LIBS: standInList([{ srcPath: base }]),
		NATIVE_UNIT_STUB_SOURCE: standIn,
		...extra,
	});
	const stub = (args: string[], extra: Record<string, string> = {}) => {
		const result = spawnSync(wrapper, [process.execPath, rustc, ...args], {
			cwd: dir,
			env: env(extra),
			encoding: "utf8",
		});
		return { status: result.status, args: result.stdout.split("\n").slice(0, -1), stderr: result.stderr };
	};

	it("tracks the Mac agentctl harness and all libraries but excludes core’s test harness", () => {
		const mac = { NATIVE_MAC_TEST_BUILD: "1" };
		for (const name of ["momo_agentctl", "momo_core", "momo_base"]) {
			const flags = [
				"--crate-name",
				name,
				"-C",
				"codegen-units=16",
				"-C",
				"incremental=build cache",
				"-C",
				"debuginfo=0",
			];
			const test = [...flags, "--test"];
			expect(stub(test).args).toEqual(test);
			const lib = [...flags, "--crate-type", "lib"];
			expect(stub(lib, mac).args).toEqual(lib);
			expect(stub(test, mac).args).toEqual(name === "momo_core" ? [...test.slice(0, 4), ...test.slice(6)] : test);
		}
	});

	it("compiles the stand-in for a listed lib-test unit, by absolute or relative source path", () => {
		for (const source of [core, "crates/core/src/lib.rs"]) {
			const args = [
				"--crate-name",
				"momo_core",
				"--edition=2024",
				source,
				"--test",
				"--emit=link",
				"-C",
				"opt-level=1",
			];
			expect(stub(args), source).toEqual({
				status: 3,
				args: args.map(arg => (arg === source ? standIn : arg)),
				stderr: "",
			});
		}
	});

	it("compiles the stand-in for a listed lib unit, either --crate-type form", () => {
		for (const crateType of [["--crate-type", "lib"], ["--crate-type=rlib"], ["--crate-type", "rlib"]]) {
			const args = ["--crate-name", "momo_base", "--edition=2024", "crates/base/src/lib.rs", ...crateType];
			expect(stub(args).args, crateType.join(" ")).toEqual(
				args.map(arg => (arg === "crates/base/src/lib.rs" ? standIn : arg)),
			);
		}
	});

	it("passes everything else to rustc unchanged", () => {
		for (const args of [
			// The lib of a crate whose tests are stubbed, and the tests of a crate whose lib is.
			["--crate-name", "momo_core", core, "--crate-type", "lib"],
			["--crate-name", "momo_base", base, "--test"],
			// A bin, a build script, cargo's probes, and a path only ending in a listed one.
			["--crate-name", "momo", base, "--crate-type", "bin"],
			["--crate-name", "build_script_build", "crates/core/build.rs", "--crate-type", "bin"],
			["-vV"],
			["-", "--crate-name", "___", "--print=file-names", "--crate-type", "lib"],
			["--crate-name", "momo_core", `/elsewhere${core}`, "--test"],
		]) {
			expect(stub(args), args.join(" ")).toEqual({ status: 3, args, stderr: "" });
		}
		const empty = stub(["--crate-name", "momo_core", core, "--test"], {
			NATIVE_UNIT_STUB_TESTS: "",
			NATIVE_UNIT_STUB_LIBS: "",
		});
		expect(empty.args).toEqual(["--crate-name", "momo_core", core, "--test"]);
	});

	it("fails loudly without a stand-in source", () => {
		const result = stub(["--crate-name", "momo_core", core, "--test"], { NATIVE_UNIT_STUB_SOURCE: "" });
		expect(result.status).not.toBe(0);
		expect(result.stderr).toContain("NATIVE_UNIT_STUB_SOURCE is not set");
	});

	it("forwards the compiler status and arguments beyond cmd.exe's length limit", () => {
		const args = ["--cfg", 'feature="test-support"', "--test", core, "-L", "x".repeat(9000)];
		expect(stub(args)).toEqual({ status: 3, args: args.map(arg => (arg === core ? standIn : arg)), stderr: "" });
	});

	it("keeps cargo's jobserver descriptors through exec on Unix", () => {
		if (process.platform !== "win32") expect(statSync(wrapper).mode & 0o111).toBe(0o111);
		expect(readFileSync(STUB, "utf8")).toContain("rustc.exec()");
	});
});
