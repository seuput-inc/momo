import { tmpdir } from "node:os";
import { core } from "../core/process";
import { ompOwnEnv } from "../omp-runtime";
import type { OmpRuntime } from "./types";

/** Stock writes the title. The core waits for its rename reply, including a model-restore retry. */
export async function renameStoredSession(
	{ bin }: Pick<OmpRuntime, "bin">,
	sessionPath: string,
	name: string,
): Promise<void> {
	await core().call(
		"omp.renameStoredSession",
		{ bin, env: ompOwnEnv(), cwd: tmpdir(), sessionPath, name },
		{ timeoutMs: 70_000 },
	);
}
