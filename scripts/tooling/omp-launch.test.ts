import { expect, it } from "vitest";
import { copyReleaseGuiEnv, guiEnvNames } from "../gui-env";

import { SESSION_OWNED_ENV } from "./omp-launch";

it("resolves the worker scratch directory in the native session environment list", () => {
	expect(SESSION_OWNED_ENV).toContain("MOMO_SCRATCH_DIR");
});

it("isolates GUI settings for VM recipes and translates just those settings for a released app", () => {
	const keys = SESSION_OWNED_ENV.filter(key => key.startsWith("MOMO_"));
	expect(keys).toContain("MOMO_BRIDGE");
	expect(guiEnvNames).toEqual(expect.arrayContaining(keys));
	const env: NodeJS.ProcessEnv = { MOMO_BRIDGE: "child", MOMO_CLI_COMMAND: "cli" };
	copyReleaseGuiEnv(env, "to-release");
	expect(Object.values(env).sort()).toEqual(["child", "child", "cli"]);
	delete env.MOMO_BRIDGE;
	copyReleaseGuiEnv(env, "from-release");
	expect(env.MOMO_BRIDGE).toBe("child");
});
