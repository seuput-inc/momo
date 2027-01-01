import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, it } from "vitest";
import { parse } from "yaml";
import {
	crateFilterCoverage,
	DEFAULT_PARALLEL_BINARIES,
	executionPlans,
	includesCrate,
	parseCrateFilter,
	runPlans,
	schedulePlans,
	selectShard,
	unitTestLegs,
} from "../.github/actions/native-check/unit-shard.mjs";
import { gitSync, initRepo } from "../e2e/fixture/test-repos";
import { withoutGitSelectors } from "../src/shared/git-env";
import costs from "./e2e-shard-costs.json";
import { deal } from "./shard-deal";

function workflow(name: string) {
	return parse(readFileSync(join(import.meta.dirname, "../.github/workflows", `${name}.yml`), "utf8"));
}

function jobs(name: string) {
	return workflow(name).jobs;
}

interface Step {
	id?: string;
	run?: string;
	if?: string;
	uses?: string;
	with?: Record<string, unknown>;
}

it("uploads the same CI build for E2E without coupling the suite to the snapshot checks", () => {
	const ci = jobs("ci");
	const steps: Step[] = ci.build.steps;
	expect(ci["build-out"]).toBeUndefined();
	expect(steps.filter(step => step.run === "bun run build")).toMatchObject([{ id: "bundle" }]);
	expect(steps.map(step => step.run)).toEqual(
		expect.arrayContaining(["bun scripts/out-snapshot.ts publish", "bun scripts/check-build-paths.ts"]),
	);
	const upload = steps.find(step => step.id === "e2e-out");
	expect(upload?.uses).toMatch(/^actions\/upload-artifact@/);
	expect(upload?.with).toMatchObject({ name: "out", path: "out/", "if-no-files-found": "error", overwrite: true });
	for (const condition of [
		"!cancelled()",
		"inputs.e2e",
		"needs.gate.result == 'success'",
		"steps.bundle.outcome == 'success'",
	]) {
		expect(upload?.if).toContain(condition);
	}
	expect(ci.build.outputs["e2e-ready"]).toContain("steps.e2e-out.outcome");
	expect(ci.e2e.if).toContain("needs.build.outputs.e2e-ready == 'success'");
});

it("stages both Windows binaries beside the Linux build, then verifies them again on every full-suite shard", () => {
	for (const [workflow, build] of [
		["ci", "build"],
		["e2e-nightly", "build-out"],
	] as const) {
		const caller = jobs(workflow);
		expect(caller[build].needs).toEqual(workflow === "ci" ? ["gate", "main-paths"] : "gate");
		expect(caller["windows-host"].needs).toBe("gate");
		expect(caller["windows-host"].uses).toBe("./.github/workflows/e2e-windows-host.yml");
		expect(caller.e2e.needs).toEqual([build, "windows-host"]);
		expect(caller.e2e.if).toContain("needs.windows-host.result == 'success'");
		expect(caller.e2e.uses).toBe("./.github/workflows/e2e-shards.yml");
	}
	expect(jobs("ci")["windows-host"].if).toContain("inputs.e2e && needs.gate.result == 'success'");
	const nightly = jobs("e2e-nightly");
	expect(nightly["windows-host"].if).toContain("!inputs.specs && !inputs.parity");
	expect(nightly.e2e.if).toContain("inputs.specs != '' || needs.windows-host.result == 'success'");
	const { stage } = jobs("e2e-windows-host");
	expect(stage.strategy.matrix.kind).toEqual(["core", "test-automation"]);
	expect(stage.strategy["fail-fast"]).toBe(false);
	const { e2e } = jobs("e2e-shards");
	expect(stage["runs-on"]).toBe(e2e["runs-on"]);
	for (const [kind, action, inputs] of [
		["core", "install", { native: "true" }],
		["test-automation", "tauri-shell", { "test-automation": "true" }],
	] as const) {
		const uses = `./.github/actions/${action}`;
		const producer = stage.steps.find((step: Step) => step.uses === uses);
		expect(producer.if).toBe(`matrix.kind == '${kind}'`);
		expect(producer.with).toMatchObject(inputs);
		const consumer = e2e.steps.find((step: Step) => step.uses === uses);
		expect(consumer.with).toMatchObject(inputs);
		if (kind === "core") {
			expect(producer.with.packages).toBe("false");
			expect(consumer.with.packages).not.toBe("false");
		}
	}
});

it("keeps one focused shard and all 25 measured full-suite shards with a literal Playwright test list", () => {
	const { e2e } = jobs("e2e-shards");
	const match = /inputs\.specs != '' && '(\[1\])' \|\| '(\[[\d, ]+\])'/.exec(e2e.strategy.matrix.shard);
	const shards = JSON.parse(match?.[2] ?? "[]") as number[];
	expect(shards).toEqual(Array.from({ length: 25 }, (_, i) => i + 1));
	expect(e2e.strategy["fail-fast"]).toBe(false);
	expect(e2e.env.SHARDS).toContain("strategy.job-total");
	const commands = e2e.steps.map((step: Step) => step.run).join("\n");
	expect(commands).toContain('bun scripts/e2e-shard.ts "$SHARD/$SHARDS"');
	expect(commands).toContain('bunx playwright test --global-timeout=2100000 --test-list "$list"');

	const weights = new Map(Object.entries(costs).map(([file, seconds]) => [file, Math.max(1, seconds)]));
	const bins = deal(
		Array.from(weights, ([file, seconds]) => ({ file, seconds })),
		shards.length,
	);
	expect(bins.flat().sort()).toEqual([...weights.keys()].sort());
	const totals = bins.map(bin => bin.reduce((sum, file) => sum + (weights.get(file) ?? 0), 0));
	expect(Math.min(...totals)).toBeGreaterThan(0);
	// The longest indivisible file sets a lower bound. It should have a runner to itself.
	expect(Math.max(...totals)).toBe(Math.max(...weights.values()));
});

interface NativeLeg {
	os: string;
	checks: string;
	shard?: string;
	"unit-crates"?: string;
}

function windowsReleaseLegs() {
	const release = jobs("release");
	const build = release["native-win-agentctl-build"];
	const compile = build.steps.find((step: Step) => step.uses === "./.github/actions/native-check");
	const matrix: NativeLeg[] = [...release.native.strategy.matrix.include, { os: build["runs-on"], ...compile.with }];
	return matrix
		.filter(leg => leg.os === "windows-latest")
		.map(leg => ({
			checks: leg.checks,
			shard: leg.shard,
			unitCrates: leg["unit-crates"],
		}));
}

it("allows checkout to retry stalled HTTP fetches only within the renderer checkout step", () => {
	const check = jobs("release").check;
	expect(check["timeout-minutes"]).toBe(15);
	expect(check.steps[0].uses).toMatch(/^actions\/checkout@/);
	expect(check.steps[0].env).toEqual({ GIT_HTTP_LOW_SPEED_LIMIT: "1", GIT_HTTP_LOW_SPEED_TIME: "60" });
	expect(JSON.stringify(check.steps.slice(1))).not.toContain("GIT_HTTP_LOW_SPEED");
});

it("partitions all Windows lib tests exactly once, including future crates (#656)", () => {
	const legs = windowsReleaseLegs();
	expect(crateFilterCoverage(unitTestLegs(legs))).toEqual([]);
	expect(legs.filter(leg => leg.checks === "clippy")).toHaveLength(1);
	expect(legs.filter(leg => leg.checks === "integration")).toHaveLength(1);

	// Each group builds whole test binaries. A second shard of any group would compile them twice again.
	const groups = legs.filter(leg => leg.checks === "unit" || leg.checks === "integration");
	expect(groups).toHaveLength(4);
	for (const leg of groups) {
		expect(leg.shard).toBeUndefined();
		expect(parseCrateFilter(leg.unitCrates)).not.toBeNull();
	}
	const owners = (name: string) => groups.filter(leg => includesCrate(parseCrateFilter(leg.unitCrates), name));
	expect(owners("momo_core")).toEqual([expect.objectContaining({ checks: "integration", unitCrates: "momo_core" })]);
	expect(owners("momo_agentctl")).toEqual([expect.objectContaining({ checks: "unit", unitCrates: "momo_agentctl" })]);
	expect(owners("momo_services")).toEqual([expect.objectContaining({ checks: "unit", unitCrates: "momo_services" })]);
	expect(owners("momo_agent")).toEqual(owners("momo_base"));
	expect(owners("momo_base")).toEqual(owners("momo_future"));
	expect(owners("momo_base")).toHaveLength(1);
});

it("runs independent push queues on dev and integration candidates, keeping PRs read-only on Linux", () => {
	const ci = workflow("ci");
	const mac = workflow("mac-main");
	for (const file of [ci, mac]) {
		expect(file.on.push.branches).toEqual(expect.arrayContaining(["dev", "omp/agent/dev-candidate-*"]));
		expect(file.concurrency.group).toContain("github.ref_name");
		expect(JSON.stringify(file)).not.toMatch(/head_commit|blood/i);
		expect(file.permissions).toEqual({ contents: "read" });
	}
	expect(ci.on.pull_request).toBeDefined();
	expect(mac.on.pull_request).toBeUndefined();
	expect(mac.jobs.mac.uses).toBe("./.github/workflows/mac-checks.yml");
	expect(mac.jobs.mac.if).toBeUndefined();
	expect(ci.jobs.native.strategy.matrix.include).toContain("github.event_name == 'push' || inputs.batch");
});

it("routes main by the release path across the entire push, even when the tip is a merge", () => {
	const ci = workflow("ci");
	const release = workflow("release");
	expect(release.on.push).toEqual({ branches: ["main"], paths: ["package.json"] });
	expect(ci.on.push.branches).toContain("main");
	expect(workflow("mac-main").on.push.branches).not.toContain("main");
	const route = ci.jobs["main-paths"];
	expect(route.if).toBe("github.event_name == 'push' && github.ref == 'refs/heads/main'");
	expect(route.steps[0].with["fetch-depth"]).toBe(0);
	expect(route.steps[1].env.BASE).toContain("github.event.before");
	expect(route.steps[1].run).toContain('git diff --quiet "$BASE" "$GITHUB_SHA" -- package.json');
	for (const job of ["static", "tooling", "check", "build", "build-windows", "native", "mac"]) {
		expect(ci.jobs[job].needs).toContain("main-paths");
		expect(ci.jobs[job].if).toContain("needs.main-paths.outputs.ordinary == 'true'");
	}
	expect(ci.jobs.mac.if).toContain("github.event_name == 'workflow_dispatch' && inputs.mac");
	expect(release.jobs.prepare.steps.find((step: Step) => step.run?.includes("mac-main.yml/runs")).run).toContain(
		"mac-main.yml/runs?branch=main&",
	);
});

it.skipIf(process.platform === "win32")("tests the main routing step on mixed pushes and invalid bases", async () => {
	const cwd = mkdtempSync(join(tmpdir(), "main-push-"));
	try {
		await initRepo(cwd);
		const before = gitSync(cwd, "rev-parse", "HEAD");
		writeFileSync(join(cwd, "package.json"), "{}");
		gitSync(cwd, "add", "package.json");
		gitSync(cwd, "commit", "-qm", "version bump");
		const bump = gitSync(cwd, "rev-parse", "HEAD");
		writeFileSync(join(cwd, "code.ts"), "export {}");
		gitSync(cwd, "add", "code.ts");
		gitSync(cwd, "commit", "-qm", "Merge integration changes");
		const script = jobs("ci")["main-paths"].steps[1].run;
		const output = join(cwd, "output");
		const route = (base: string) => {
			writeFileSync(output, "");
			const result = spawnSync("bash", ["-e", "-c", script], {
				cwd,
				env: { ...withoutGitSelectors(process.env), BASE: base, GITHUB_SHA: "HEAD", GITHUB_OUTPUT: output },
			});
			return [result.status, readFileSync(output, "utf8").trim()];
		};
		expect(route(before)).toEqual([0, "ordinary=false"]);
		expect(route(bump)).toEqual([0, "ordinary=true"]);
		expect(route("missing")).toEqual([1, ""]);
	} finally {
		rmSync(cwd, { recursive: true, force: true });
	}
});

it("builds native binaries and the app bundle on every OS and splits 7 GB macOS Clippy", () => {
	const ci = jobs("ci");
	const mac = jobs("mac-checks");
	const action = (id: string): Step[] =>
		parse(readFileSync(join(import.meta.dirname, "../.github/actions", id, "action.yml"), "utf8")).runs.steps;
	const windows = ci["build-windows"];
	expect(windows?.["runs-on"]).toBe("windows-latest");
	expect(windows.if).toContain("github.event_name == 'push' || inputs.batch");
	expect(ci.build["runs-on"]).toBe("ubuntu-latest");
	expect(mac["mac-smoke"]["runs-on"]).toBe("macos-latest");
	expect(mac["mac-smoke"].steps).toContainEqual(
		expect.objectContaining({ uses: "./.github/actions/shell-mac-inputs" }),
	);
	for (const steps of [jobs("omp-vitest")["bins-linux"].steps, windows.steps, action("shell-mac-inputs")]) {
		expect(steps.find((step: Step) => step.uses === "./.github/actions/install").with.native).toBe("true");
	}
	for (const steps of [ci.build.steps, windows.steps, action("shell-mac-inputs")]) {
		expect(steps.some((step: Step) => step.run?.includes("bun run build"))).toBe(true);
	}
	expect(mac.native.strategy.matrix.include.map((leg: NativeLeg) => leg.checks)).toEqual([
		"clippy-lib-test",
		"clippy-targets",
		"unit",
		"unit",
		"integration",
	]);
	const commands = action("native-check").map(step => step.run);
	for (const selection of ["--all-targets", "--lib --profile test", "--lib --bins --test '*'"])
		expect(commands).toContain(`cargo clippy --locked --workspace ${selection} -- -D warnings`);
	expect(commands).toContain("cargo test --locked --workspace --bins --test '*'");
	expect(commands).toContain("cargo test --locked --workspace --doc");
	expect(commands.join("\n")).not.toContain("--tests");
});

it("checks the contracts and build paths in the release even without a pre-existing CI run", () => {
	const release = jobs("release");
	const steps: Step[] = release.static.steps;
	expect(steps[0].with).toMatchObject({ "fetch-depth": 0, filter: "blob:none" });
	const commands = steps.map(step => step.run).join("\n");
	for (const command of [
		"bun run check:types",
		"bunx biome check",
		"bun scripts/lint-surfaces.mjs",
		"bun scripts/rust-runtime-scope.ts --check-inventory",
		"bun run licenses:check",
		'bun scripts/lint-fix-tests.mjs "$BASE..$HEAD_SHA"',
	])
		expect(commands).toContain(command);
	expect(release.static.if).toContain("needs.prepare.outputs.ci_verified != 'true'");
	const bundle: Step[] = release.build.steps;
	const upload = bundle.findIndex(step => step.with?.name === "out");
	expect(bundle.slice(0, upload).map(step => step.run)).toEqual(
		expect.arrayContaining([
			"bun run build",
			"bun scripts/out-snapshot.ts publish",
			"bun scripts/check-build-paths.ts",
		]),
	);
	expect(release.publish.if).toContain("needs.build.result == 'success'");
	expect(release.publish.if).toContain("needs.static.result == 'success'");
	expect(release.check.steps).toContainEqual(
		expect.objectContaining({ run: expect.stringContaining("work-verdict-replay.test.tsx") }),
	);
});

it("keeps the release preflight checkout small while retaining the parent comparison (#668)", () => {
	const release = jobs("release");
	const checkout = release.prepare.steps.find((step: Step) => step.uses?.startsWith("actions/checkout@"));
	expect(checkout.with).toMatchObject({ "fetch-depth": 2, "sparse-checkout-cone-mode": false });
	expect(checkout.with["sparse-checkout"].trim().split("\n").sort()).toEqual([
		"CHANGELOG.md",
		"package.json",
		"scripts/ci-failure.sh",
		"scripts/release-ci-verify.mjs",
		"src/shared/omp-minimum.json",
	]);
});

it("keeps a single workspace build per runner without manual release concurrency caps (#656, #668)", () => {
	const release = jobs("release");
	const native = release.native;
	expect(native.needs).toBe("prepare");
	expect(native.strategy["fail-fast"]).toBe(false);
	expect(native.strategy["max-parallel"]).toBeUndefined();
	expect(release.publish.needs).toContain("native");
	expect(release.publish.if).toContain("needs.native.result == 'success'");
	const producer = release["native-win-agentctl-build"];
	const consumers = release["native-win-agentctl"];
	expect(producer.needs).toBe("prepare");
	expect(producer.if).toBe(native.if);
	expect(producer.steps.filter((step: Step) => step.uses === "./.github/actions/native-check")).toHaveLength(1);
	expect(consumers.needs).toBe("native-win-agentctl-build");
	expect(consumers.if).toBe("needs.native-win-agentctl-build.result == 'success'");
	expect(consumers.strategy["fail-fast"]).toBe(false);
	expect(consumers["runs-on"]).toBe(producer["runs-on"]);
	expect(JSON.stringify(consumers)).not.toMatch(/cargo test|native-toolchain|actions\/native-check"/);
	const dir = join(import.meta.dirname, "../.github/actions/native-check");
	const action = readFileSync(join(dir, "action.yml"), "utf8");
	const runner = readFileSync(join(dir, "unit-shard.mjs"), "utf8");
	expect(runner).toContain("RUSTC_WRAPPER: buildWrapper(dir)");
	expect(runner).toContain("NATIVE_UNIT_STUB_TESTS: standInList(plan.stubTests)");
	expect(runner).toContain("NATIVE_UNIT_STUB_LIBS: standInList(plan.stubLibs)");
	expect(runner).toContain('"test", "--locked", "--workspace", ...selection, "--no-run"');
	expect(runner).toContain("missingLibBinaries(libManifests, targets)");
	expect(runner).toContain("if (standIn) throw");
	expect([JSON.stringify(release), action, runner].join("\n")).not.toMatch(
		/max-parallel|CARGO_BUILD_JOBS|RUST_TEST_THREADS|--test-threads|--jobs\b|\s-j(?:\d|\s)/,
	);
});

it.each(["win32", "linux"] as const)(
	"starts heavy %s tests before Cargo finishes, keeping the other tests exactly once",
	async platform => {
		const plan = (name: string, count: number) => ({
			target: { name, manifestPath: `${name}/Cargo.toml` },
			tests: Array.from({ length: count }, (_, index) => `${name}::test${index}`),
		});
		const linked = [plan("small", 2), plan("momo_base", 7), plan("momo_agentctl", 8), plan("momo_core", 5)];
		let finished = false;
		async function* artifacts() {
			yield* linked;
			finished = true;
		}
		const started: string[] = [];
		const actual: string[] = [];
		for await (const { target, tests } of schedulePlans(artifacts(), platform)) {
			if (!finished) started.push(target.name);
			const total = platform === "win32" ? 2 : 1;
			for (let shard = 1; shard <= total; shard++) actual.push(...selectShard(tests, shard, total));
		}
		expect(started).toEqual(["momo_base", "momo_agentctl"]);
		expect(actual.sort()).toEqual(linked.flatMap(item => item.tests).sort());
	},
);

it("starts Windows release core when linked and still fails on a late integration build error", async () => {
	const integration = windowsReleaseLegs().find(leg => leg.checks === "integration");
	const core = { target: { name: "momo_core", manifestPath: "core/Cargo.toml" }, tests: ["case"] };
	async function* artifacts() {
		yield core;
		throw new Error("late integration build failure");
	}
	const scheduled = schedulePlans(artifacts(), "win32", integration?.unitCrates);
	expect((await scheduled.next()).value).toBe(core);
	await expect(scheduled.next()).rejects.toThrow("late integration build failure");
});

it("starts Windows release services on link and preserves both full suites and their failures (#1136)", async () => {
	const dedicated = windowsReleaseLegs().find(leg => leg.unitCrates === "momo_services");
	expect(dedicated).toBeDefined();
	const plan = (name: string, count: number) => {
		const tests = Array.from({ length: count }, (_, i) => `case_${i}`);
		const target = { name, manifestPath: `${name}/Cargo.toml`, executable: name, kinds: ["lib"] };
		return executionPlans(target, tests, tests, 1, 1)[0];
	};
	const services = plan("momo_services", 577);
	const agent = plan("momo_agent", 1067);
	for (const order of [
		[services, agent],
		[agent, services],
	]) {
		let linked = false;
		async function* artifacts() {
			yield* order;
			linked = true;
		}
		const scheduled = schedulePlans(artifacts(), "win32", dedicated?.unitCrates);
		expect((await scheduled.next()).value).toBe(services);
		expect(linked).toBe(false);
		expect((await scheduled.next()).value).toBe(agent);
		expect(linked).toBe(true);
		expect((await scheduled.next()).done).toBe(true);
	}
	async function* artifacts(fail = false) {
		yield services;
		if (fail) throw new Error("late Cargo failure");
		yield agent;
	}
	const run = (fail: boolean) =>
		runPlans(
			schedulePlans(artifacts(fail), "win32", dedicated?.unitCrates),
			DEFAULT_PARALLEL_BINARIES,
			async item => {
				expect(item.batches).toEqual([[]]);
				expect(item.mine).toBe(item.tests);
				return item === services;
			},
		);
	expect(await run(false)).toEqual([true, false]);
	await expect(run(true)).rejects.toThrow("late Cargo failure");
	for (const [os, units] of [
		["win32", undefined],
		["win32", "!momo_services,momo_agentctl,momo_core"],
		["linux", dedicated?.unitCrates],
	] as const)
		expect((await schedulePlans(artifacts(), os, units).next()).value).toBe(agent);
});

// v0.18.9 (run 49782204015): 28b37ee5b changed only tauri-shell/Cargo.toml, a workspace of its own, but every Rust
// cache's prefix hashed it, so each native/momo cache missed outright ("No cache found"): macOS integration 11m12s,
// both momo-bin producers about 7m20s, the release 13m16s. Since 25 Nov 2026, 15 of the 23 commits that moved the
// prefix touched only tauri-shell's or shell-preview's manifest. Swatinem/rust-cache hashes each workspace member's
// whole manifest (its [profile]s too) into the key's last part, and a miss there still restores the newest entry
// under the same prefix. Only native/momo's virtual root manifest, which no member owns, and the cargo config the
// shell workspaces read from outside their own roots belong in the prefix.
it("keys the shared Rust cache prefix on native/momo's virtual root and cargo config alone", () => {
	const root = join(import.meta.dirname, "..");
	const steps = (dir: string): Step[] =>
		parse(readFileSync(join(root, ".github/actions", dir, "action.yml"), "utf8")).runs.steps;
	const cache = steps("native-toolchain").find(step => step.uses?.startsWith("Swatinem/rust-cache@"));
	// All branches restore. Avoid a second branch-scoped copy of main's multi-GB caches.
	expect(cache?.if).toBeUndefined();
	const expr = (value: string) => `\${{ ${value} }}`;
	expect(cache?.with?.["save-if"]).toBe(expr("github.ref == 'refs/heads/main'"));
	expect(cache?.with?.["shared-key"]).toBe(expr("inputs.shared-key"));
	const hashed = /^v0-rust-\$\{\{ hashFiles\((.+)\) \}\}$/
		.exec(String(cache?.with?.["prefix-key"]))?.[1]
		.split(",")
		.map(file => file.trim().replace(/^'(.*)'$/, "$1"));
	expect(hashed).toEqual(["native/momo/Cargo.toml", "native/momo/.cargo/config.toml"]);
	// The key's last part (members' manifests, Cargo.lock, cargo config) exists only with the environment hash.
	expect(cache?.with?.["add-rust-environment-hash-key"] ?? "true").toBe("true");
	const manifest = (dir: string) => readFileSync(join(root, dir, "Cargo.toml"), "utf8");
	expect(manifest("native/momo")).toMatch(/^\[workspace\]$/m);
	expect(manifest("native/momo")).not.toMatch(/^\[package\]$/m);
	// Every other workspace a cache keeps is a root package, so Swatinem hashes its manifest itself.
	const sources = [
		...readdirSync(join(root, ".github/workflows")).map(name => jobs(name.replace(/\.yml$/, ""))),
		...readdirSync(join(root, ".github/actions")).map(dir => ({ [dir]: { steps: steps(dir) } })),
	];
	const kept = new Set<string>();
	for (const source of sources)
		for (const job of Object.values<{ steps?: Step[] }>(source ?? {}))
			for (const step of job.steps ?? [])
				if (step.uses === "./.github/actions/native-toolchain")
					for (const dir of String(step.with?.workspaces ?? "native/momo")
						.trim()
						.split("\n"))
						kept.add(dir.trim());
	expect([...kept].sort()).toEqual([
		"native/momo",
		"native/momo/crates/shell-preview",
		"native/momo/crates/tauri-shell",
	]);
	for (const dir of kept) if (dir !== "native/momo") expect(manifest(dir), dir).toMatch(/^\[package\]$/m);
});

it("never stages, caches or packs a bundled browser again (Preview runs the installed Chrome, Edge or Chromium)", () => {
	const root = join(import.meta.dirname, "..");
	const files = [
		...readdirSync(join(root, ".github/workflows")).map(name => `.github/workflows/${name}`),
		...readdirSync(join(root, ".github/actions")).map(name => `.github/actions/${name}/action.yml`),
	];
	const offending: string[] = [];
	for (const file of files) {
		readFileSync(join(root, file), "utf8")
			.split("\n")
			.forEach((line, index) => {
				const named = /preview-browser/i.test(line);
				// Allowed: the package checks that prove there is none, and the CDP driver's test scratch folder.
				const allowed = /test ! -e .*preview-browser"?\s*$/.test(line) || /preview-browser-fixture/.test(line);
				if (/brave/i.test(line) || (named && !allowed)) offending.push(`${file}:${index + 1}: ${line.trim()}`);
			});
	}
	expect(offending).toEqual([]);
	expect(existsSync(join(root, ".github/actions/stage-preview-browser"))).toBe(false);
	expect(existsSync(join(root, "scripts/stage-preview-browser.ts"))).toBe(false);
	expect(existsSync(join(root, "resources/preview-browser.json"))).toBe(false);
	// Each package still proves it carries none.
	const release = readFileSync(join(root, ".github/workflows/release.yml"), "utf8");
	expect(release).toContain('test ! -e "$APP/Contents/Resources/preview-browser"');
	expect(release).toContain("test ! -e dist/win-unpacked/resources/preview-browser");
});
