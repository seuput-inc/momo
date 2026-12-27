/** Fast local release checks. A missing or stale bundle belongs to release.yml's fresh build. */
import { dropGitSelectors } from "../src/shared/git-env";
import { inputHash, rebuildReason } from "./build-cache";
import { run } from "./build-lock";

export const PEER_CONTRACT = "scripts/tooling/peer-contract.test.ts";
// Use the installed runner, including in the pre-push hook's copy of a commit.
export const PEER_CHECK = ["node", "node_modules/vitest/vitest.mjs", "run", "--project=tooling", PEER_CONTRACT];

export function bundleSkipReason(root: string, inPlace: boolean): string | undefined {
	if (!inPlace) return "this working tree is not the pushed commit";
	return rebuildReason(root, inputHash(root, process.env), process.env);
}

if (import.meta.main) {
	dropGitSelectors();
	const started = performance.now();
	const checks = [run(PEER_CHECK), run([process.execPath, "scripts/check-captured-tables.ts"])];
	const reason = bundleSkipReason(process.cwd(), true);
	if (reason) console.log(`[contracts] Skipping the local bundle (${reason}). The release build checks it.`);
	else checks.push(run([process.execPath, "scripts/check-main-bundle.ts"]));
	const failed = (await Promise.all(checks)).some(result => result.code !== 0);
	console.log(`[contracts] ${failed ? "failed" : "passed"} in ${Math.round(performance.now() - started)}ms`);
	if (failed) process.exitCode = 1;
}
