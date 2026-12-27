import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, expect, it } from "vitest";
import { inputHash, writeStamp } from "./build-cache";
import { bunBin } from "./test-bun";

const root = join(import.meta.dirname, "..");
const script = join(root, "scripts/check-contracts.ts");
let cwd: string;

// Keep the real gate and stamp logic. Tiny stand-ins make each failure independent
// and avoid starting another Vitest pool inside the tooling suite.
beforeEach(() => {
	cwd = mkdtempSync(join(tmpdir(), "momo-contracts-"));
	mkdirSync(join(cwd, "node_modules/vitest"), { recursive: true });
	mkdirSync(join(cwd, "scripts"));
	writeFileSync(
		join(cwd, "node_modules/vitest/vitest.mjs"),
		`import assert from "node:assert/strict";
		assert.deepEqual(process.argv.slice(2), ["run", "--project=tooling", "scripts/tooling/peer-contract.test.ts"]);
		console.log("ran peer"); if (process.env.FAIL_CONTRACT === "peer") process.exitCode = 1;`,
	);
	for (const [name, file] of [
		["tables", "check-captured-tables"],
		["bundle", "check-main-bundle"],
	]) {
		writeFileSync(
			join(cwd, `scripts/${file}.ts`),
			`console.log("ran ${name}"); if (process.env.FAIL_CONTRACT === "${name}") process.exitCode = 1;`,
		);
	}
});
afterEach(() => rmSync(cwd, { recursive: true, force: true }));

function run(fail = "") {
	const env = { ...process.env, FAIL_CONTRACT: fail, MOMO_FORCE_BUILD: "0" };
	return spawnSync(bunBin(), [script], { cwd, env, encoding: "utf8" });
}

function build() {
	mkdirSync(join(cwd, "out"));
	writeFileSync(join(cwd, "out/entry.js"), "entry");
	writeStamp(cwd, inputHash(cwd, process.env));
}

it("runs local contracts on a fresh checkout and never checks someone else's bundle", () => {
	const { scripts } = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
	expect(scripts["check:contracts"]).toBe("bun scripts/check-contracts.ts");
	expect(scripts["check:release-ci"]).toBeUndefined();
	for (const reason of ["no out/", "inputs changed since out/ was built"]) {
		const check = run("bundle");
		expect(check.status, check.stderr).toBe(0);
		expect(check.stdout).toContain("ran peer");
		expect(check.stdout).toContain("ran tables");
		expect(check.stdout).not.toContain("ran bundle");
		expect(check.stdout).toContain(reason);
		if (reason === "no out/") {
			build();
			writeFileSync(join(cwd, "package.json"), '{"version":"1.0.0"}');
		}
	}
});

it.each(["peer", "tables", "bundle"])("blocks promotion on a failing %s check and reports all three", name => {
	build();
	const check = run(name);
	expect(check.status, check.stderr).toBe(1);
	for (const stage of ["peer", "tables", "bundle"]) expect(check.stdout).toContain(`ran ${stage}`);
	expect(check.stdout).toContain("[contracts] failed");
});
