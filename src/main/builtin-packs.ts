import { join } from "node:path";
import { core } from "./core/process";

type PackId = "pstack" | "ecc" | "ponytail" | "interfaces" | "matt";

/** Resolve the launch roots together with the updater's discovery. An unavailable pack keeps its bundled root. */
export async function builtinPackDirs(builtinDir: string, userDataDir?: string) {
	const dirs = await core()
		.call<Partial<Record<PackId, string>>>("ext.builtinPackDirs", {
			builtinDir,
			userDataDir: userDataDir || undefined,
		})
		.then(
			reply => reply.result,
			() => undefined,
		);
	return (id: PackId) => dirs?.[id] ?? join(builtinDir, id);
}
