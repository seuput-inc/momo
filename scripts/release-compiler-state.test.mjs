import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { parse } from "yaml";
import { previousSnapshot } from "../.github/actions/restore-compiler-state/select.mjs";

const action = name =>
	parse(readFileSync(join(import.meta.dirname, "../.github/actions", name, "action.yml"), "utf8")).runs.steps;
const restore = action("restore-compiler-state");
const save = action("save-compiler-state");
const env = { KEY: "mac-native-unit", GITHUB_REPOSITORY_ID: "11", GITHUB_RUN_NUMBER: "181" };
const run = {
	id: 7,
	run_number: 180,
	head_sha: "a".repeat(40),
	event: "push",
	head_branch: "main",
	path: ".github/workflows/release.yml",
	status: "completed",
	conclusion: "failure",
	repository: { id: 11 },
	head_repository: { id: 11 },
};
const artifact = {
	id: 42,
	name: env.KEY,
	expired: false,
	digest: `sha256:${"c".repeat(64)}`,
	workflow_run: { id: 7, head_sha: run.head_sha, head_branch: "main", repository_id: 11, head_repository_id: 11 },
};

describe("release compiler state", () => {
	it("accepts completed main builds even when tests failed, never other workflows, refs, PRs or forks", () => {
		for (const event of ["push", "workflow_dispatch"]) {
			expect(previousSnapshot([{ ...run, event }], [artifact], env)).toEqual({ run: 7, artifact: 42 });
		}
		for (const change of [
			{ event: "pull_request" },
			{ head_branch: "dev" },
			{ path: ".github/workflows/ci.yml" },
			{ status: "in_progress" },
			{ run_number: 181 },
			{ run_number: null },
			{ head_sha: "" },
			{ repository: { id: 12 } },
			{ head_repository: { id: 12 } },
		])
			expect(previousSnapshot([{ ...run, ...change }], [artifact], env)).toBeUndefined();
		for (const change of [
			{ expired: true },
			{ name: "mac-native-integration" },
			{ digest: "" },
			...[
				{ id: 8 },
				{ head_sha: "b".repeat(40) },
				{ head_branch: "dev" },
				{ head_repository_id: 12 },
				{ repository_id: 12 },
			].map(fields => ({ workflow_run: { ...artifact.workflow_run, ...fields } })),
		])
			expect(previousSnapshot([run], [{ ...artifact, ...change }], env)).toBeUndefined();
	});

	it("downloads the selected ID into staging and uses only a verified digest", () => {
		const [key, previous, download, stage, legacy] = restore;
		expect(key.if).toContain("github.ref == 'refs/heads/main'");
		for (const part of [
			"runner.os",
			"runner.arch",
			"inputs.profile",
			"inputs.name",
			"Cargo.lock",
			"rust-toolchain.toml",
		])
			expect(key.env.KEY).toContain(part);
		expect(previous.run).toContain("actions/workflows/release.yml/runs?branch=main");
		expect(download.with["run-id"]).toContain("steps.previous.outputs.run");
		expect(download.with["artifact-ids"]).toContain("steps.previous.outputs.artifact");
		expect(download.with["digest-mismatch"]).toBe("error");
		expect(stage.if).toBe("steps.download.outcome == 'success'");
		expect(legacy.uses).toMatch(/^actions\/cache\/restore@/);
		expect(legacy.if).toContain("steps.stage.outcome != 'success'");
		expect(save[0].if).toContain("!cancelled()");
		expect(save[0].if).toContain("github.ref == 'refs/heads/main'");
		expect(save[1].with.path).toContain("/native-tree");
		expect(save[1].uses).toMatch(/^actions\/upload-artifact@/);
		expect(save[1].with).toMatchObject({ "retention-days": 1, "compression-level": 0 });
	});

	it("round trips only incremental data and never promotes a truncated archive", () => {
		const root = mkdtempSync(join(tmpdir(), "compiler-state-"));
		try {
			const stage = join(root, "compiler-snapshot");
			mkdirSync(stage);
			const source = join(root, "producer/target/debug/incremental");
			mkdirSync(source, { recursive: true });
			writeFileSync(join(source, "dep-graph.bin"), "verified state");
			writeFileSync(join(source, "../test-executable"), "never restore");
			const shell = (cwd, script, temp) =>
				execFileSync("bash", ["-c", script.replace("git rev-parse HEAD:native/momo", "echo abc")], {
					cwd,
					env: {
						...process.env,
						PROFILE: "debug",
						GITHUB_ACTION_PATH: join(import.meta.dirname, "../.github/actions/save-compiler-state"),
						RUNNER_TEMP: temp,
						GITHUB_OUTPUT: join(root, "outputs"),
					},
					stdio: "pipe",
				});
			shell(join(root, "producer"), save[0].run, stage);
			// An already completed pack is reused even after its source is gone.
			rmSync(source, { recursive: true });
			shell(join(root, "producer"), save[0].run, stage);
			const unpack = () => shell(root, restore[3].run, root);
			unpack();
			expect(readdirSync(join(root, "target/debug"))).toEqual(["incremental"]);
			expect(readFileSync(join(root, "target/debug/incremental/dep-graph.bin"), "utf8")).toBe("verified state");
			// Only an unchanged native tree allows reusing the snapshot without a new upload.
			const output = join(root, "outputs");
			expect(readFileSync(output, "utf8")).toBe("same-source=true\n");
			const changed = join(root, "changed");
			mkdirSync(changed);
			writeFileSync(join(stage, "native-tree"), "def\n");
			writeFileSync(output, "");
			shell(changed, restore[3].run, root);
			expect(readFileSync(output, "utf8")).toBe("");
			writeFileSync(join(stage, "incremental.tar.zst"), "truncated");
			expect(unpack).toThrow();
			expect(readFileSync(join(root, "target/debug/incremental/dep-graph.bin"), "utf8")).toBe("verified state");
		} finally {
			rmSync(root, { recursive: true, force: true });
		}
	});
});
