import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { expect, it } from "vitest";
import { parse } from "yaml";
import { deal } from "./shard-deal";
import smokeCosts from "./windows-release-costs.json";

const GITHUB = join(import.meta.dirname, "../.github");
function workflow(name: string) {
	return parse(readFileSync(join(GITHUB, "workflows", `${name}.yml`), "utf8")).jobs;
}
function action(name: string): Step[] {
	return parse(readFileSync(join(GITHUB, "actions", name, "action.yml"), "utf8")).runs.steps;
}
interface Step {
	id?: string;
	name?: string;
	uses?: string;
	if?: string;
	run?: string;
	env?: Record<string, string>;
	"continue-on-error"?: boolean;
	with?: Record<string, string>;
}
const RUN_ARTIFACT = "./.github/actions/run-artifact";
const isDownload = (step: Step) => step.uses?.startsWith("actions/download-artifact@") || step.uses === RUN_ARTIFACT;
const release = workflow("release");
const windows = workflow("windows-app-set");
const steps: Step[] = windows["win-e2e"].steps;

it("prepares all eight shards with build and requires its success before downloading out (#1124)", () => {
	const caller = release["windows-app-set"];
	expect(caller.needs).toBe("prepare");
	expect(caller.if).toBe("needs.prepare.outputs.release == 'true'");
	expect(caller.permissions).toEqual({ contents: "read", actions: "read" });
	expect(caller.with.release_set).toBe(true);
	const download = steps.findIndex(step => step.with?.name === "out");
	const wait = steps[download - 1];
	expect(wait).toMatchObject({
		name: "Wait for the checked app bundle",
		if: "inputs.release_set",
		shell: "bash",
		env: { GH_TOKEN: expect.stringMatching(/^\$\{\{ github\.token \}\}$/) },
		run: "bash scripts/ci-wait-job.sh build 1800 --require-success",
	});
	expect(wait["continue-on-error"]).toBeUndefined();
	expect(steps[download]["continue-on-error"]).toBeUndefined();
	expect(steps.findIndex(step => step.run?.includes("ci-wait-job.sh"))).toBe(download - 1);
	expect(release.publish.needs).toContain("build");
	expect(release.publish.if).toContain("needs.build.result == 'success'");
});

it("checks same-run inputs on Windows without compiling another release copy", () => {
	const producer = release["bins-win"];
	expect(producer.strategy["fail-fast"]).toBe(false);
	const binaries: Step[] = producer.steps;
	const stage = binaries.findIndex(step => step.name === "Stage checked native binaries");
	expect(stage).toBeGreaterThan(-1);
	expect(binaries[stage].with).toMatchObject({ packages: "false", native: "true" });
	expect(binaries[stage].with?.policy).toBeUndefined();
	const upload = binaries.findIndex(step => step.name === "Upload checked Windows binaries");
	for (const action of ["install", "tauri-shell", "memory"]) {
		const build = binaries.findIndex(step => step.uses === `./.github/actions/${action}`);
		expect(build).toBeGreaterThan(-1);
		expect(upload).toBeGreaterThan(build);
		expect(binaries[build]["continue-on-error"]).toBeUndefined();
	}
	expect(binaries[upload].if).toBeUndefined();
	expect(binaries[upload].with).toMatchObject({ "if-no-files-found": "error", overwrite: true });
	const uploads = producer.strategy.matrix.include.filter((entry: { kind: string }) => entry.kind !== "release");
	const kinds = uploads.map((entry: { kind: string }) => entry.kind);
	expect(kinds).toEqual(["core", "test-automation", "memory"]);
	const downloads = steps.filter(isDownload);
	expect(downloads.map(step => step.with?.name)).toEqual([
		"out",
		"windows-app-test-automation",
		"windows-app-memory",
		"windows-app-core",
	]);
	expect(downloads[0].with).toEqual({ name: "out", path: "out" });
	for (const step of downloads) expect(step.if).toBe("inputs.release_set");
	expect(downloads[0].uses).toBe(RUN_ARTIFACT);
	for (const { kind, path } of uploads) {
		const download = downloads.find(step => step.with?.name === `windows-app-${kind}`)!;
		expect(download.uses).toBe(RUN_ARTIFACT);
		expect(download.with).toEqual({ name: `windows-app-${kind}`, path });
		const join = steps[steps.indexOf(download) - 1];
		expect(join.if).toBe("inputs.release_set");
		expect(join["continue-on-error"]).toBeUndefined();
		expect(join.run).toBe(
			`bash scripts/ci-wait-job.sh "bins-win (windows, ${kind})" 2700 "Upload checked Windows binaries" --required`,
		);
	}
	expect(steps.find(step => step.uses === "./.github/actions/install")?.with?.native).toContain(
		"release_set && 'false'",
	);
	for (const action of ["tauri-shell", "memory"])
		expect(steps.find(step => step.uses === `./.github/actions/${action}`)?.if).toBe("!inputs.release_set");
	const check = steps.findIndex(step => step.run?.includes("build-native.ts --check"));
	expect(check).toBeGreaterThan(steps.indexOf(downloads.at(-1)!));
	expect(steps[check]?.run).toContain("build:tauri -- --check --test-automation");
	expect(steps[check]?.run).toContain("build:memory -- --check");
	// build-agent-desktop.ts calls ensureNative(): only after the checked momo-bin is in place, never a cold compile.
	const agentDesktop = steps.findIndex(step => step.run?.includes("build:agent-desktop"));
	expect(agentDesktop).toBeGreaterThan(check);
	expect(steps[agentDesktop]?.run).toBe("bun run build:agent-desktop");
	expect(agentDesktop).toBeLessThan(steps.findIndex(step => step.name === "Package (unpacked)"));
});

// v0.18.14 (run 50175500484): every shard idled 174-181 s in the join for `bins-win (windows, core)`, then spent
// 19-78 s downloading Chromium and listing the @smoke tests, work that needs none of the joined binaries.
it("downloads Chromium and selects the shard's tests while the binary producers still build", () => {
	const stage = steps.findIndex(step => step.run?.includes("playwright install chromium"));
	const join = steps.findIndex(step => step.run?.includes("ci-wait-job.sh"));
	const handle = steps.findIndex(step => step.name === "Sysinternals Handle");
	expect(handle).toBeGreaterThan(-1);
	expect(steps[handle].run).toContain("Get-AuthenticodeSignature");
	expect(steps[handle].run).toContain("$signature.Status -ne 'Valid'");
	expect(steps[handle].run).toContain("O=Microsoft Corporation");
	expect(handle).toBeLessThan(join);
	expect(stage).toBeGreaterThan(steps.findIndex(step => step.uses === "./.github/actions/install-omp"));
	expect(stage).toBeLessThan(join);
	expect(steps[stage].if).toBeUndefined();
	expect(steps[stage].run).toMatch(/if .*RELEASE_SET.*true.*\n.*--smoke.*\n.*else\s+bun run build /);
	expect(steps[stage].run).not.toContain("build:agent-desktop");
	// biome-ignore lint/suspicious/noTemplateCurlyInString: GitHub Actions expressions matched literally
	const shardEnv = { SHARD: "${{ matrix.shard }}", TOTAL: "${{ strategy.job-total }}" };
	expect(steps[stage].env).toMatchObject(shardEnv);
	const run = steps.findIndex(step => step.name === "Required Windows app set");
	expect(steps[run].run).toContain("--test-list smoke.txt");
	expect(stage).toBeLessThan(run);
});

it.each([
	["win", "core", ".cache/momo-bin", "bun scripts/build-native.ts --check"],
	["win", "memory", "resources/ai-memory-bin", "bun run build:memory -- --check"],
	["win", "release", "resources/momo-tauri", "bun run build:tauri -- --check"],
	["win-smoke", "test-automation", "resources/momo-tauri", "bun run build:tauri -- --check --test-automation"],
])("%s checks this run's %s bytes without depending on a cache save", (job, kind, path, check) => {
	const inputs: Step[] = release[job].steps;
	expect(release["bins-win"].strategy.matrix.include).toContainEqual(expect.objectContaining({ kind, path }));
	const download = inputs.findIndex(step => step.with?.name === `windows-app-${kind}`);
	expect(download).toBeGreaterThan(0);
	expect(inputs[download - 1].run).toBe(
		`bash scripts/ci-wait-job.sh "bins-win (windows, ${kind})" 2700 "Upload checked Windows binaries" --required`,
	);
	expect(inputs[download].uses).toBe(RUN_ARTIFACT);
	expect(inputs[download].with?.path).toBe(path);
	expect(inputs[download + 1].run).toBe(check);
	const consumer = inputs.findIndex(step =>
		job === "win" ? step.name === "Package" : step.uses === "./.github/actions/update-candidate",
	);
	expect(consumer).toBeGreaterThan(download + 1);
	expect(inputs.some(step => step.uses === "./.github/actions/tauri-shell" || step.with?.native === "true")).toBe(
		false,
	);
});

it("prepares the Windows test host during packaging but waits for the verified setup before installing", () => {
	const smoke = release["win-smoke"];
	expect(smoke.needs).toBe("prepare");
	const inputs: Step[] = smoke.steps;
	const join = inputs.findIndex(step => step.uses === "./.github/actions/update-candidate");
	expect(join).toBeGreaterThan(inputs.findIndex(step => step.uses === "./.github/actions/install"));
	expect(inputs[join].with).toMatchObject({ producer: "win", path: expect.stringMatching(/\/win-smoke-setup$/) });
	expect(inputs[join + 1].run).toContain("Start-Process -FilePath $setup");
	expect(inputs[join + 2].run).toContain("tauri-release-automation-check.ts --expect-automation");
	expect(inputs[join + 2].run).toContain("bun scripts/tauri-native-smoke.ts");
	expect(release.publish.if).toContain("needs.win-smoke.result == 'success'");
});

// Run 49679378404: `win-update-real (feed)` read "Artifact not found for name: momo-win" 2 s after `win`'s upload
// step succeeded, while `installer` downloaded it 0.75 s later.
it("tries a download of an artifact another job just uploaded again after short waits, and fails on the last miss", () => {
	const tries = action("run-artifact");
	const downloads = tries.filter(step => step.uses?.startsWith("actions/download-artifact@"));
	const pinned = workflow("release").publish.steps.find((step: Step) =>
		step.uses?.startsWith("actions/download-artifact@"),
	).uses;
	expect(downloads.length).toBeGreaterThanOrEqual(3);
	expect(downloads.length).toBeLessThanOrEqual(4);
	const input = (name: string) => `\${{ inputs.${name} }}`;
	const waits: number[] = [];
	downloads.forEach((download, i) => {
		expect(download.uses).toBe(pinned);
		expect(download.with).toEqual({ name: input("name"), path: input("path") });
		expect(download.id).toBe(`try-${i + 1}`);
		const last = i === downloads.length - 1;
		// Every try but the last may miss; the last one's failure is the job's.
		expect(download["continue-on-error"] ?? false).toBe(!last);
		if (i === 0) {
			expect(download.if).toBeUndefined();
			return;
		}
		const missed = `steps.try-${i}.outcome == 'failure'`;
		expect(download.if).toBe(missed);
		const wait = tries[tries.indexOf(download) - 1];
		expect(wait.if).toBe(missed);
		const seconds = Number(wait.run?.match(/&& sleep (\d+)$/)?.[1]);
		expect(seconds).toBeGreaterThan(0);
		waits.push(seconds);
	});
	// Short, growing waits: the miss lasted about a second.
	expect(waits).toEqual([...waits].sort((a, b) => a - b));
	expect(waits.reduce((sum, s) => sum + s, 0)).toBeLessThanOrEqual(60);
	expect(tries.filter(step => step.run).every(step => !step.run?.includes("${{"))).toBe(true);
});

// v0.18.14 (run 50175500484): release-update-mac held its candidate 28 s for `mac`, which spent the last 10 s of it
// in post-job steps after its last check had passed (32 s in run 49782204015, which saved a cold Tauri cache).
it("launches a candidate once every check of its producer passed, not after the producer's post-job cache saves", () => {
	const VERIFIED = "Prove the shipped app has no WebDriver server";
	expect(action("update-candidate").at(-1)?.run).toBe(
		`bash scripts/ci-wait-job.sh "$JOB" 1800 "${VERIFIED}" --required`,
	);
	for (const producer of ["mac", "win"]) {
		const packaging: Step[] = release[producer].steps;
		const last = packaging.findIndex(step => step.name === VERIFIED);
		expect(last, producer).toBeGreaterThan(packaging.findIndex(step => step.name === "Upload update candidate"));
		// The step runs only after every earlier step succeeded; after it come only the failure reports.
		for (const step of packaging.slice(0, last + 1)) {
			expect(step.if, `${producer}: ${step.name ?? step.uses}`).toBeUndefined();
			expect(step["continue-on-error"], `${producer}: ${step.name ?? step.uses}`).toBeUndefined();
		}
		for (const step of packaging.slice(last + 1)) expect(step.if, producer).toBe("failure()");
		expect(release.publish.if).toContain(`needs.${producer}.result == 'success'`);
	}
});

it("downloads through run-artifact wherever a step waited on another job's upload with ci-wait-job", () => {
	const lists: [string, Step[]][] = [];
	for (const file of readdirSync(join(GITHUB, "workflows")).filter(name => name.endsWith(".yml"))) {
		const jobs = workflow(file.slice(0, -4)) ?? {};
		for (const [name, job] of Object.entries<{ steps?: Step[] }>(jobs))
			if (job.steps) lists.push([`${file} ${name}`, job.steps]);
	}
	for (const name of readdirSync(join(GITHUB, "actions"))) lists.push([`actions/${name}`, action(name) ?? []]);
	let joins = 0;
	for (const [where, steps] of lists) {
		steps.forEach((step, i) => {
			if (!step.run?.includes("ci-wait-job.sh")) return;
			const next = steps[i + 1];
			if (!next || !isDownload(next)) return;
			joins++;
			expect(next.uses, `${where}: the download after step ${i}`).toBe(RUN_ARTIFACT);
		});
	}
	// update-candidate, the Mac core, three Windows package inputs, the test host and four Windows app set inputs.
	expect(joins).toBe(10);
});

/** The release set's shard numbers, read from the matrix expression `inputs.release_set && '[…]' || '[1]'`. */
function releaseShards(): number[] {
	const match = /inputs\.release_set && '(\[[\d,]+\])' \|\| '\[1\]'/.exec(windows["win-e2e"].strategy.matrix.shard);
	return JSON.parse(match?.[1] ?? "[]");
}

it("retains both Windows diagnostics once each without serializing the installer", () => {
	const contracts = steps.find(step => step.run?.includes("scripts/verify-no-node.test.ts"));
	expect(contracts?.if).toBe("matrix.shard == 1");
	expect(contracts?.run).toContain("e2e/fixture/shell-launch.test.ts scripts/e2e-app-entry.test.ts");
	const lock = steps.find(step => step.run === "bun scripts/omp-update-lock-check.ts");
	expect(lock?.if).toBe("!inputs.release_set || matrix.shard == 2");
	for (const step of [contracts, lock]) expect(step?.["continue-on-error"]).toBeUndefined();
});

it("requires one independent report per release shard before publishing and keeps diagnostic grep separate", () => {
	const shards = releaseShards();
	expect(shards).toEqual(Array.from({ length: shards.length }, (_, i) => i + 1));
	const strategy = windows["win-e2e"].strategy;
	expect(strategy["fail-fast"]).toBe(false);
	const required = steps.find(step => step.name === "Required Windows app set");
	expect(required?.if).toBe("inputs.release_set");
	expect(required?.run).toContain("--grep @smoke --forbid-only --test-list smoke.txt");
	expect(required?.run).toContain("windows-release-reporter.mjs");
	expect(steps.find(step => step.run?.includes("E2E_GREP"))?.if).toBe("!inputs.release_set");
	const gate = windows["verify-windows-set"];
	expect(gate.needs).toBe("win-e2e");
	expect(gate.if).toBe("!cancelled() && inputs.release_set");
	expect(gate.steps.at(-1).run).toContain(`node scripts/windows-release-reporter.mjs reports ${shards.length}\n`);
	expect(gate.steps.at(-1).run).toContain('test "$SHARDS" = success');
	expect(release.publish.if).toContain("needs.windows-app-set.result == 'success'");
	// A rerun requires each shard's bundle wait and the three checked binary uploads.
	const rerun = release.publish.steps.find(
		(step: Step) => step.name === "Match parallel gates to the latest producers",
	);
	const named = [...(rerun?.run ?? "").matchAll(/currentShard\("windows-app-set \/ win-e2e \((\d+)\)"\)/g)];
	expect(named.map(match => Number(match[1]))).toEqual(shards);
});

// v0.18.14 (run 50175500484): three shards dealt by costs measured on run 48996019640 ran 80, 97 and 140 s of tests;
// shard 3 (`remote-devices`, `preview`, `split-select`, `interrupted-resume`, `remote-host-family`) ended 2.6 min
// after the first and held `publish`. The measured costs dealt over the release shards keep every shard near an even
// split, and an added @smoke spec that outgrows them calls for another shard instead of a longer release.
it("keeps all measured @smoke files in eight balanced shards of at most 50 seconds", () => {
	const shards = releaseShards();
	expect(shards).toHaveLength(8);
	const files = Object.entries(smokeCosts).map(([file, seconds]) => ({ file, seconds: Math.max(1, seconds) }));
	for (const { file } of files) expect(existsSync(join(import.meta.dirname, "../e2e", file)), file).toBe(true);
	const weight = new Map(files.map(({ file, seconds }) => [file, seconds]));
	const bins = deal(files, shards.length);
	expect(bins.flat().sort()).toEqual([...weight.keys()].sort());
	const totals = bins.map(bin => bin.reduce((sum, file) => sum + (weight.get(file) ?? 0), 0));
	const even = totals.reduce((sum, seconds) => sum + seconds, 0) / shards.length;
	expect(Math.max(...totals)).toBeLessThanOrEqual(50);
	expect(Math.max(...totals)).toBeLessThanOrEqual(even * 1.1);
});
