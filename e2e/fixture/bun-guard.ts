import { execFileSync } from "node:child_process";
import { writeFile } from "node:fs/promises";
import { join } from "node:path";

/** Both stock's worker and the session run Bun in this private project.
 * Check the actual Bun preload before launching anything that could contact a provider. */
export async function guardBun(project: string, env: NodeJS.ProcessEnv, preload: string, marker: string) {
	await writeFile(join(project, "bunfig.toml"), `preload = ${JSON.stringify([`./${preload}`])}\n`);
	execFileSync(
		"bun",
		["-e", `if(globalThis[${JSON.stringify(marker)}]!==true)throw new Error("Provider guard missing")`],
		{ cwd: project, env, windowsHide: true },
	);
}
