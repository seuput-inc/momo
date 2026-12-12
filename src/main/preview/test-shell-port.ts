/**
 * Tests only: this connection plays the shell for the core's asks on the shell's port (port 0, attached by `ipc.start`
 * with `windowCreates`), as `tauri-shell/src/core_ipc.rs` answers them. `answer` is called with each ask's method and
 * arguments; what it returns (or throws) is the shell's answer.
 */

import { core } from "../core/process";
import { IPC_POLICY } from "../web/ipc-policy";

export type ShellAnswer = (method: string, args: Record<string, unknown>) => unknown;

/** Attaches this connection as the shell (with `userData`) and answers the core's asks until the returned stop. */
export async function playShell(userData: string, answer: ShellAnswer): Promise<() => void> {
	await core().call("ipc.start", { policy: IPC_POLICY, userData, windowCreates: true });
	return core().on("port", (data, _bin, generation) => {
		const { port, ask, method, args } = data as {
			port: number;
			ask: number;
			method: string;
			args: Record<string, unknown>;
		};
		if (port !== 0) return;
		void (async () => answer(method, args))().then(
			value => core().call("ports.answer", { port, ask, ok: true, value: value ?? null }, { generation }),
			error => core().call("ports.answer", { port, ask, ok: false, message: String(error) }, { generation }),
		);
	});
}
