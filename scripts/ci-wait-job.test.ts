import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

// Replay the jobs API locally. Simulate one poll interval without waiting or
// contacting GitHub. A second sleep fails the test instead of retrying forever.
describe("parallel release consumers", () => {
	let dir: string;
	const job = "bins-win (windows, core)";
	const upload = "Upload checked Windows binaries";
	const proof = "Prove the shipped app has no WebDriver server";
	// Shell functions work in Git Bash too, independent of PATH and executable bits.
	const script = `
gh() {
  [[ "$*" == "api repos/test/release/actions/runs/1/jobs?filter=latest&per_page=100" ]] || return 1
  if [[ -f pause ]]; then cat last.json; else cat first.json; fi
}
sleep() {
  [[ ! -f pause ]] || exit 2
  echo "$1" > pause
}
${readFileSync(join(import.meta.dirname, "ci-wait-job.sh"), "utf8")}`;
	beforeEach(() => {
		dir = mkdtempSync(join(tmpdir(), "momo-release-wait-"));
	});
	afterEach(() => rmSync(dir, { recursive: true, force: true }));

	function wait(name: string, step: string, first: object | undefined, last?: object, consumer = "win-e2e") {
		for (const [id, data] of [
			["first", first],
			["last", last],
		] as const)
			writeFileSync(join(dir, `${id}.json`), JSON.stringify({ jobs: data ? [{ name, ...data }] : [] }));
		const args = step === "--require-success" ? [step] : [step, "--required"];
		return spawnSync("bash", ["-s", "--", name, "30", ...args], {
			input: script,
			cwd: dir,
			encoding: "utf8",
			env: {
				...process.env,
				GITHUB_JOB: consumer,
				GITHUB_REPOSITORY: "test/release",
				GITHUB_RUN_ID: "1",
			},
		});
	}

	it("waits for the whole build even when out has uploaded", () => {
		const check = wait(
			"build",
			"--require-success",
			{ status: "in_progress", steps: [{ name: "Upload out", conclusion: "success" }] },
			{ status: "completed", conclusion: "success" },
		);
		expect(check.status, check.stderr).toBe(0);
		expect(Number(readFileSync(join(dir, "pause"), "utf8"))).toBeGreaterThan(0);
	});

	it.each(["failure", "cancelled", "skipped"])("fails closed on a missing then %s build", conclusion => {
		const check = wait("build", "--require-success", undefined, { status: "completed", conclusion });
		expect(check.status).toBe(1);
		expect(check.stdout).toContain("No successful completion for build in run 1");
	});

	it.each([
		[job, upload, 12, "win-e2e"],
		[job, upload, 5, "win"],
		["bins-mac", "Upload checked macOS binaries", 12, "mac"],
		["win", "Upload update candidate", 12, "win-smoke"],
		["win", proof, 3, "win-update-real"],
	] as const)("waits for %s / %s for %i s on %s and proceeds before cache saves", (name, step, seconds, consumer) => {
		const check = wait(
			name,
			step,
			{ status: "in_progress", steps: [] },
			{
				status: "in_progress",
				steps: [{ name: step, conclusion: "success" }],
			},
			consumer,
		);
		expect(check.status, check.stderr).toBe(0);
		expect(Number(readFileSync(join(dir, "pause"), "utf8"))).toBe(seconds);
	});

	it.each([
		{ status: "completed", conclusion: "failure", steps: [{ name: upload, conclusion: "success" }] },
		{ status: "completed", conclusion: "success", steps: [] },
		{ status: "completed", conclusion: "success", steps: [{ name: upload, conclusion: "skipped" }] },
	])("rejects a missing upload or failed producer", result => {
		const check = wait(job, upload, result);
		expect(check.status).toBe(1);
		expect(check.stdout).toContain(`No successful ${upload}`);
	});
});
