import { execFileSync } from "node:child_process";
import { resolve } from "node:path";

// Use a trusted CLI supplied by the operator. Never run anything from the inspected tree.
export function packageLayout(cli: string, app: string): { resources: string; executable: string } {
	const output: unknown = JSON.parse(
		execFileSync(resolve(cli), ["package-layout", app], { encoding: "utf8", timeout: 10000, maxBuffer: 1048576 }),
	);
	if (
		!output ||
		typeof output !== "object" ||
		!("resources" in output) ||
		typeof output.resources !== "string" ||
		!("executable" in output) ||
		typeof output.executable !== "string"
	)
		throw new Error("Invalid package layout");
	return { resources: output.resources, executable: output.executable };
}
