import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { parse } from "yaml";

const workflow = parse(readFileSync(join(import.meta.dirname, "../.github/workflows/release.yml"), "utf8"));
const steps: { id?: string; run?: string }[] = workflow.jobs.prepare.steps;
const meta = steps.find(step => step.id === "meta")?.run;
// Exercise the real prepare script up to the changelog check, with both remote lookups kept offline.
const beforeHeading = meta?.match(/^([\s\S]+)\nHEADING=/)?.[1];
if (!beforeHeading) throw new Error("Missing release tag check before the changelog in prepare");

function checkTag(code: number, dryRun = false) {
	const cwd = mkdtempSync(join(tmpdir(), "release-tag-"));
	const script = `
		jq() { echo 1.2.3; }
		curl() { echo 200; }
		git() { echo "$*" >&2; return "$LS_REMOTE_STATUS"; }
		${beforeHeading}
		echo reached-changelog
	`;
	const { status, stdout, stderr } = spawnSync("bash", ["-e", "-c", script], {
		cwd,
		encoding: "utf8",
		env: {
			PATH: process.env.PATH,
			DRY_RUN: String(dryRun),
			LS_REMOTE_STATUS: String(code),
			GITHUB_OUTPUT: "outputs",
		},
	});
	expect(stderr).toContain("ls-remote --exit-code --tags origin refs/tags/v1.2.3");
	return { status, stdout, outputs: readFileSync(join(cwd, "outputs"), "utf8") };
}

describe("release.yml tag lookup", () => {
	it("stops on an existing tag except in a dry run", () => {
		const existing = checkTag(0);
		expect(existing.status).toBe(0);
		expect(existing.outputs).toContain("release=false\nci_verified=false");
		expect(existing.stdout).not.toContain("reached-changelog");
		expect(checkTag(0, true)).toMatchObject({ status: 0, stdout: expect.stringContaining("reached-changelog") });
	});

	it("continues when the tag is absent", () => {
		expect(checkTag(2)).toMatchObject({ status: 0, stdout: expect.stringContaining("reached-changelog") });
	});

	it.each([1, 128])("fails on lookup error %i even in dry runs", code => {
		for (const dryRun of [false, true]) {
			const { status, stdout, outputs } = checkTag(code, dryRun);
			expect(status).toBe(code);
			expect(stdout).toContain("::error::");
			expect(stdout).toContain(`git ls-remote exited ${code}`);
			expect(stdout).not.toContain("reached-changelog");
			expect(outputs).not.toMatch(/^release=/m);
		}
	});
});
