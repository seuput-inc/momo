import { app } from "electron";
import { core } from "../core/process";

/** How long the core may take to name a Terminal panel's ssh (it writes the config at most). */
const TERMINAL_TIMEOUT_MS = 30_000;

let running = false;

/** The computer woke, was unlocked or came back online: dropped forwards and watches go again now (`ssh.toolsWake`). */
export function wakeSshTools(): void {
	if (running && core().generation !== 0)
		void core()
			.call("ssh.toolsWake", {})
			.catch(() => {});
}

/** What a Terminal panel PTY runs to reach a saved host; refused before Settings › SSH tools started. */
export function sshTerminalCommand(target: unknown): Promise<{ bin: string; args: string[] }> {
	if (!running) throw new Error("SSH tools are not running");
	return core()
		.call<{ bin: string; args: string[] }>("ssh.terminal", { target }, { timeoutMs: TERMINAL_TIMEOUT_MS })
		.then(({ result }) => result);
}

/**
 * Settings › SSH tools run in the core (`native/momo/crates/services/src/ssh/tools.rs`): it serves the page's
 * `ssh-tools:*` channels and tells every desktop window the state and the questions itself. Main starts them with its
 * userData folder and the variables it holds that the core was not started with, on its start and on every core's
 * `ready` (a new core starts the saved forwards again, C151), and closes them on quit.
 */
export function registerSshToolsIpc(): void {
	running = true;
	const start = () => {
		void core()
			.call("ssh.tools", { userData: app.getPath("userData"), env: core().envSinceStart() })
			.catch(error => console.warn("Could not restore SSH forwards:", error));
	};
	start();
	core().on("ready", start);
	app.on("will-quit", () => {
		running = false;
		if (core().generation !== 0)
			void core()
				.call("ssh.toolsClose", {})
				.catch(() => {});
	});
}
