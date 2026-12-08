import { readFileSync } from "node:fs";

// Keep the stock harness and the VM recipe runner on the same isolation boundary.
export const guiEnvNames = readFileSync(
	new URL("../native/momo/crates/services/src/vms/gui-env.txt", import.meta.url),
	"utf8",
)
	.trim()
	.split(/\r?\n/);

// Released apps and their updaters read the namespace compiled into their binary.
export function copyReleaseGuiEnv(env: NodeJS.ProcessEnv, direction: "to-release" | "from-release"): void {
	for (const key of guiEnvNames) {
		const legacy = key.replace(/^MOMO(?=_)/, "OMP_GUI");
		const value = env[direction === "to-release" ? key : legacy];
		if (value !== undefined) env[direction === "to-release" ? legacy : key] = value;
	}
}
