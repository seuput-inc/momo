import * as os from "node:os";
import * as path from "node:path";

import { BOTS_FOLDER } from "../shared/bots";

export function botStorage(userData: string) {
	return { root: path.join(os.homedir(), BOTS_FOLDER), file: path.join(userData, "bots.json") };
}

/** Keep desktop config and session discovery on the same Agent profile. */
export function agentDir(): string {
	return process.env.PI_CODING_AGENT_DIR || path.join(os.homedir(), ".omp", "agent");
}
