/**
 * A pseudo-terminal for `gh auth login`, which refuses to run without a TTY.
 * Production runs it in stock omp's `PtySession` inside the stock helper
 * worker (`pty.request` in resources/gui-bridge/stock-helper/terminals.ts):
 * no second native addon, and the worker's stdin EOF kills it with the app.
 */
import { core } from "../core/process";
import { ompAvailability, refuseWithoutOmp } from "../omp-availability";
import { stockHelperHost } from "../stock-helper";

export interface PtyChunk {
	/** Output since the previous read (may be empty when the process just exited). */
	data: string;
	exited: boolean;
	exitCode?: number;
	error?: string;
}

export interface PtyHandle {
	/** Resolves with the next output or the exit; after an exit chunk, never call again. */
	read(): Promise<PtyChunk>;
	write(data: string): void;
	kill(): void;
}

export interface PtySpawn {
	application: string;
	args: string[];
	cwd: string;
	env: Record<string, string>;
}

export type PtyLauncher = (spawn: PtySpawn) => Promise<PtyHandle>;

export async function openLoginPty(spawn: PtySpawn, host: string): Promise<PtyHandle> {
	const { result: owner, generation } = await core().call<string>(
		"gh.loginPtyCreate",
		{ host, spawn },
		{ timeoutMs: Infinity },
	);
	const options = { generation, timeoutMs: Infinity };
	return {
		read: async () => (await core().call<PtyChunk>("gh.loginPtyRead", { owner }, options)).result,
		write: data => {
			void core()
				.call("gh.loginPtyWrite", { owner, data }, options)
				.catch(() => {});
		},
		kill: () => {
			void core()
				.call("gh.loginPtyKill", { owner }, options)
				.catch(() => {});
		},
	};
}

export const stockPtyLauncher: PtyLauncher = async spawn => {
	if (ompAvailability() === "missing") throw refuseWithoutOmp("omp is not installed yet");
	return openLoginPty(spawn, stockHelperHost());
};
