// A unit test can import native clients without compiling Rust. Stage only when
// a test actually resolves a binary in this checkout (Cargo serializes builders).
import { execFileSync } from "node:child_process";
import { existsSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join, relative, resolve } from "node:path";
import { vi } from "vitest";
import { bindAgentPaths } from "../src/main/agent-paths";
import { bindMomoPaths } from "../src/main/momo-paths";
import { BOTS_FOLDER, LEGACY_WORKTREES_FOLDER, WORKSPACES_FOLDER } from "../src/shared/momo-paths";
import { claimRunTemp } from "./run-temp";

// A standalone test has no shell to supply its launch facts. Tests can select their isolated omp profile
// inside a case, while the default stays in this worker's temporary home.
bindAgentPaths({
	get ompAgentDir() {
		return process.env.PI_CODING_AGENT_DIR || join(claimRunTemp(), `omp-agent-${process.pid}`);
	},
});
// Momo's roots follow a case's own `MOMO_TEST_MOMO_HOME` (vitest.setup.ts gives each worker one), as the shell
// resolves them at launch (`paths.rs` `momo_home`).
const momoRoot = (folder: string) => join(testMomoHome(), ...folder.split("/"));
const testMomoHome = () => process.env.MOMO_TEST_MOMO_HOME || homedir();
bindMomoPaths({
	get momoPaths() {
		return {
			home: testMomoHome(),
			botsRoot: momoRoot(BOTS_FOLDER),
			workspacesRoot: momoRoot(WORKSPACES_FOLDER),
			legacyWorktreesRoot: momoRoot(LEGACY_WORKTREES_FOLDER),
		};
	},
});

vi.mock(import("../src/main/native-bin"), async importOriginal => {
	const native = await importOriginal();
	const root = resolve(import.meta.dirname, "..");
	// The CI install verified the binary hashes and source record before launching any workers.
	const verified = process.env.MOMO_TEST_NATIVE_CHECKOUT;
	if (verified && relative(root, verified) === "") return native;
	const checkout = dirname(native.nativeBinPath("momo"));
	const marker = join(claimRunTemp(), "native-staged");
	return {
		...native,
		nativeBinPath(name: Parameters<typeof native.nativeBinPath>[0]) {
			const bin = native.nativeBinPath(name);
			if (dirname(bin) === checkout && !existsSync(marker)) {
				execFileSync("bun", ["scripts/build-native.ts", "--ensure"], { cwd: root });
				writeFileSync(marker, "");
			}
			return bin;
		},
	};
});
