import { readFileSync } from "node:fs";
import { GH_GUARD_ENV } from "../../resources/gui-bridge/gh-guard-core";

// The test runner must clear the native spawn's entire denylist before loading stock omp.
const launch = readFileSync(
	new URL("../../native/momo/crates/agentctl/src/sidecar/launch.rs", import.meta.url),
	"utf8",
);
const session = launch.split("pub const SESSION_OWNED_ENV:")[1].split("];")[0];
export const SESSION_OWNED_ENV = session
	.split("&[\n")[1]
	.split(",")
	.map(item => item.trim())
	.filter(Boolean)
	.map(item => {
		if (item === "crate::procs::SESSION_TAG_ENV") return "MOMO_SESSION_TAG";
		if (item === "crate::agent::worker_scratch::ENV") return "MOMO_SCRATCH_DIR";
		if (item === "GH_GUARD_ENV") return GH_GUARD_ENV;
		return JSON.parse(item) as string;
	});
