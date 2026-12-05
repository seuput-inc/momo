import * as fs from "node:fs";
import * as nodePath from "node:path";
import { fixtureEnv } from "./fixture-env";
import { FIXTURE_OMP_VERSION } from "./version";

/** Stock `omp update --check`. */
export function runUpdateCheck(): void {
	// Stock's check: `MOMO_TEST_LATEST_OMP` is the registry's newest (default: this version).
	// `MOMO_TEST_UPDATE_CHECK_LOG=<file>` gets one line per check: the first PATH entry, the `omp`
	// stock's `update` would resolve (`$which("omp")`).
	const latest = fixtureEnv.MOMO_TEST_LATEST_OMP || FIXTURE_OMP_VERSION;
	if (fixtureEnv.MOMO_TEST_UPDATE_CHECK_LOG) {
		const first = (process.env.PATH ?? "").split(nodePath.delimiter)[0] ?? "";
		fs.appendFileSync(fixtureEnv.MOMO_TEST_UPDATE_CHECK_LOG, `${first}\n`);
	}
	const newer = latest.localeCompare(FIXTURE_OMP_VERSION, undefined, { numeric: true }) > 0;
	console.log(
		`Current version: ${FIXTURE_OMP_VERSION}\n${newer ? `New version available: ${latest}` : "Already up to date"}`,
	);
}
