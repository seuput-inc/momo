/** Check the assets required by the chosen shell before starting any workers. Both boot paths use
 * MOMO_APP_ENTRY's grandparent to resolve the pinned build (shell/src/startup.rs, layout). */
import * as fs from "node:fs";
import * as path from "node:path";

export function appEntry(env: NodeJS.ProcessEnv = process.env): string {
	return path.resolve(
		env.MOMO_E2E_OUT ?? "out",
		env.MOMO_NATIVE_BOOT === "1" ? "renderer/index.html" : "main/index.js",
	);
}

/** Throws, naming the missing file and how to build, when the app entry does not exist. Returns the entry. */
export function assertAppBuilt(env: NodeJS.ProcessEnv = process.env): string {
	const entry = appEntry(env);
	const required = [entry];
	if (env.MOMO_NATIVE_BOOT === "1") required.push(path.resolve(path.dirname(entry), "../preload/tauri.js"));
	for (const file of required) {
		if (fs.statSync(file, { throwIfNoEntry: false })?.isFile()) continue;
		throw new Error(
			`No build: ${file} does not exist, so no test can start the app. ` +
				"Run `bun run build` or `bun run check:changed` first (or point MOMO_E2E_OUT at a built out/).",
		);
	}
	return entry;
}
