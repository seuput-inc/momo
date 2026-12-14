import { readFileSync } from "node:fs";
import { join } from "node:path";
import { expect, it } from "vitest";
import { parse } from "yaml";

function workflow(name: string) {
	return parse(readFileSync(join(import.meta.dirname, "../.github/workflows", `${name}.yml`), "utf8")).jobs;
}
interface Step {
	name?: string;
	uses?: string;
	if?: string;
	run?: string;
	with?: Record<string, string>;
}
const release = workflow("release");
const windows = workflow("windows-app-set");
const steps: Step[] = windows["win-e2e"].steps;

it("checks same-run inputs on Windows without compiling another release copy", () => {
	expect(release["windows-app-set"].needs).toEqual(["prepare", "build"]);
	expect(release["windows-app-set"].permissions.actions).toBe("read");
	expect(release["windows-app-set"].with.release_set).toBe(true);
	const producer = release["bins-win"];
	expect(producer.strategy["fail-fast"]).toBe(false);
	const uploads = producer.strategy.matrix.include.filter((entry: { path?: string }) => entry.path);
	const kinds = uploads.map((entry: { kind: string }) => entry.kind);
	expect(kinds).toEqual(["core", "test-automation", "memory"]);
	const downloads = steps.filter(step => step.uses?.startsWith("actions/download-artifact@"));
	expect(downloads.map(step => step.with)).toEqual([
		{ name: "out", path: "out" },
		...uploads.map(({ kind, path }: { kind: string; path: string }) => ({ name: `windows-app-${kind}`, path })),
	]);
	for (const step of downloads) expect(step.if).toBe("inputs.release_set");
	const join = steps.findIndex(step => step.name === "Join the Windows binary producers");
	expect(join).toBeGreaterThan(steps.indexOf(downloads[0]));
	expect(steps[join + 1]).toBe(downloads[1]);
	expect(steps[join].if).toBe("inputs.release_set");
	expect(steps[join].run).toContain(`for leg in ${kinds.join(" ")}; do`);
	expect(steps[join].run).toContain('bash scripts/ci-wait-job.sh "bins-win (windows, $leg)" 2700 --require-success');
	expect(steps.find(step => step.uses === "./.github/actions/install")?.with?.native).toContain(
		"release_set && 'false'",
	);
	for (const action of ["tauri-shell", "memory"])
		expect(steps.find(step => step.uses === `./.github/actions/${action}`)?.if).toBe("!inputs.release_set");
	const check = steps.findIndex(step => step.run?.includes("build-native.ts --check"));
	expect(check).toBeGreaterThan(steps.indexOf(downloads.at(-1)!));
	expect(steps[check]?.run).toContain("build:tauri -- --check --test-automation");
	expect(steps[check]?.run).toContain("build:memory -- --check");
	const stage = steps.findIndex(step => step.run?.includes("build:agent-desktop"));
	expect(stage).toBeGreaterThan(check);
	expect(steps[stage]?.run).toMatch(/if .*RELEASE_SET.*true.*\n.*--smoke.*\n.*else\s+bun run build /);
});

it("requires a successful memory build before the Windows package downloads it", () => {
	const packaging: Step[] = release.win.steps;
	const download = packaging.findIndex(step => step.with?.name === "windows-app-memory");
	expect(download).toBeGreaterThan(0);
	expect(packaging[download - 1].run).toBe(
		'bash scripts/ci-wait-job.sh "bins-win (windows, memory)" 900 --require-success',
	);
});

it("requires three independent reports before publishing and keeps diagnostic grep separate", () => {
	const strategy = windows["win-e2e"].strategy;
	expect(strategy.matrix.shard).toContain("inputs.release_set && '[1,2,3]' || '[1]'");
	expect(strategy["fail-fast"]).toBe(false);
	const required = steps.find(step => step.name === "Required Windows app set");
	expect(required?.if).toBe("inputs.release_set");
	expect(required?.run).toContain("--grep @smoke --forbid-only --test-list smoke.txt");
	expect(required?.run).toContain("windows-release-reporter.mjs");
	expect(steps.find(step => step.run?.includes("E2E_GREP"))?.if).toBe("!inputs.release_set");
	const gate = windows["verify-windows-set"];
	expect(gate.needs).toBe("win-e2e");
	expect(gate.if).toBe("!cancelled() && inputs.release_set");
	expect(gate.steps.at(-1).run).toContain("node scripts/windows-release-reporter.mjs reports 3");
	expect(gate.steps.at(-1).run).toContain('test "$SHARDS" = success');
	expect(release.publish.if).toContain("needs.windows-app-set.result == 'success'");
});
