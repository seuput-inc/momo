import * as os from "node:os";
import * as path from "node:path";

/**
 * The external omp runtime's agent folder: desktop config and session discovery stay on the same Agent profile. Momo's
 * own folders are `momo-paths.ts`.
 */
export function agentDir(): string {
	return process.env.PI_CODING_AGENT_DIR || path.join(os.homedir(), ".omp", "agent");
}
