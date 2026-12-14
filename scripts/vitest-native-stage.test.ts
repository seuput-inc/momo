import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, it, vi } from "vitest";
import { needsNative, stagedNative, startNativeStage } from "./vitest-native-stage";

it("only prebuilds for selected suites that need a checkout binary", () => {
	expect(needsNative("scripts/build-lock.test.ts", true)).toBe(true);
	expect(needsNative("scripts/tooling/agents-md.test.ts", true)).toBe(true);
	expect(needsNative("scripts/tooling/omp-runtime.test.ts", false)).toBe(true);
	expect(needsNative("scripts/tooling/omp-runtime.test.ts", true)).toBe(false);
	expect(needsNative("scripts/tooling/bridge-restore-subagents-stock.test.ts", false)).toBe(false);
	expect(needsNative("scripts/agent-commit.test.ts", true, "win32")).toBe(false);
	expect(needsNative("scripts/agent-commit.test.ts", true, "darwin")).toBe(true);
	expect(needsNative("scripts/lock-slots.test.ts", false)).toBe(true);
	expect(needsNative("scripts/lock-slots.test.ts", true)).toBe(false);
	expect(needsNative("scripts/setup-assets-health.test.ts", false)).toBe(true);
	expect(needsNative("scripts/build-native.test.ts", false)).toBe(false);
});

it("starts one ensure and wakes both early and late consumers after success", async () => {
	const root = mkdtempSync(join(tmpdir(), "native-stage-"));
	mkdirSync(join(root, "scripts"));
	writeFileSync(
		join(root, "scripts/build-native.ts"),
		'if (process.argv[2] !== "--ensure") process.exit(1); require("node:fs").appendFileSync("calls", "x");',
	);
	expect(await stagedNative(root)).toBe(false);
	startNativeStage(root, root);
	startNativeStage(root, root);
	expect(await Promise.all([stagedNative(root), stagedNative(root)])).toEqual([true, true]);
	expect(await stagedNative(root)).toBe(true);
	expect(readFileSync(join(root, "calls"), "utf8")).toBe("x");
});

it("propagates a failed build to waiting and subsequent workers", async () => {
	const root = mkdtempSync(join(tmpdir(), "native-stage-"));
	const stage = join(root, "native-stage");
	mkdirSync(stage);
	const waiting = stagedNative(root);
	writeFileSync(join(stage, "failed"), "");
	await expect(waiting).rejects.toThrow("Native staging failed");
	await expect(stagedNative(root)).rejects.toThrow("Native staging failed");
});

it("respects the CI verification of this checkout only", async () => {
	const root = mkdtempSync(join(tmpdir(), "native-stage-"));
	vi.stubEnv("MOMO_TEST_NATIVE_CHECKOUT", root);
	try {
		startNativeStage(root, root);
		expect(await stagedNative(root)).toBe(false);
	} finally {
		vi.unstubAllEnvs();
	}
});
