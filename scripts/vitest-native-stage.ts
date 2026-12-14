// Vitest's sequencer knows the selected files before the renderer starts. When
// a suite needs a real binary, build once alongside the other files.
// The runner owns the build, so no worker blocks its watchdog or a test timeout.
import { execFile } from "node:child_process";
import { existsSync, mkdirSync, watch, writeFileSync } from "node:fs";
import { join, relative } from "node:path";
import { bunBin } from "./test-bun";
import { INSTALLED_OMP } from "./tooling/test-bridge-probe";

// These call nativeBinPath or systemOmp during collection, even under a
// name filter. A new suite omitted here still gets the lazy path check.
const collectWithNative = new Set([
	"scripts/build-lock.test.ts",
	"scripts/tooling/agents-md.test.ts",
	"scripts/tooling/ecc/ecc-stock.test.ts",
	"scripts/tooling/formal/formal-stock.test.ts",
	"scripts/tooling/interfaces/interfaces-stock.test.ts",
]);
const runWithNative = new Set([
	"scripts/lock-slots.test.ts",
	"scripts/setup-assets-health.test.ts",
	"scripts/tooling/omp-runtime.test.ts",
]);

export function needsNative(file: string, filtered: boolean, platform = process.platform): boolean {
	return (
		collectWithNative.has(file) ||
		(file === "scripts/tooling/bridge-restore-request-stock.test.ts" && existsSync(INSTALLED_OMP)) ||
		(platform !== "win32" && file === "scripts/agent-commit.test.ts") ||
		(!filtered && runWithNative.has(file))
	);
}

export function verifiedNative(root: string): boolean {
	const verified = process.env.MOMO_TEST_NATIVE_CHECKOUT;
	return !!verified && relative(root, verified) === "";
}

export function startNativeStage(root: string, temp: string): void {
	const stage = join(temp, "native-stage");
	if (verifiedNative(root) || existsSync(stage) || existsSync(join(temp, "native-staged"))) return;
	mkdirSync(stage);
	// The sequencer runs before vitest.setup.ts adds Bun to the worker's PATH.
	execFile(bunBin(), ["scripts/build-native.ts", "--ensure"], { cwd: root }, error => {
		if (error) console.error(error);
		writeFileSync(join(stage, error ? "failed" : "ready"), "");
	});
}

/** An importing fork can arrive before or after the runner finishes. Subscribe
 * before checking again so even a build finishing during registration wakes it. */
export async function stagedNative(temp: string): Promise<boolean> {
	const stage = join(temp, "native-stage");
	if (!existsSync(stage)) return false;
	const ready = join(stage, "ready");
	if (existsSync(ready)) return true;
	await new Promise<void>((resolve, reject) => {
		const failed = join(stage, "failed");
		const watcher = watch(stage, check);
		watcher.on("error", reject);
		function check() {
			if (existsSync(ready)) resolve();
			else if (existsSync(failed)) reject(new Error("Native staging failed. See build-native output above."));
			else return;
			watcher.close();
		}
		check();
	});
	return true;
}
