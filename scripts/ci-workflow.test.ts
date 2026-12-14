import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { expect, it } from "vitest";
import { parse } from "yaml";
import { schedulePlans, selectShard } from "../.github/actions/native-check/unit-shard.mjs";
import costs from "./e2e-shard-costs.json";
import { deal } from "./shard-deal";

function jobs(name: string) {
	return parse(readFileSync(join(import.meta.dirname, "../.github/workflows", `${name}.yml`), "utf8")).jobs;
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
		expect(caller[build].needs).toBe("gate");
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
