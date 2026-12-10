/** The lid policy (lid-awake.ts) over this platform's real tools; null where no backend exists. */

import { execFile, execFileSync, spawn } from "node:child_process";
import { join } from "node:path";
import { promisify } from "node:util";
import { core } from "../core/process";
import { LidAwake, type LidAwakeLog, type LidBackend } from "./lid-awake";
import { MacLidBackend } from "./lid-backend-mac";
import { WindowsLidBackend } from "./lid-backend-windows";

const run = promisify(execFile);

export async function windowsHasBattery(file: string, prefix: readonly string[] = []): Promise<boolean> {
	const { result } = await core().call<boolean>(
		"keepAwake.windowsBattery",
		{ file, prefix, env: process.env, cwd: process.cwd() },
		{ timeoutMs: 37_000 },
	);
	return result;
}

/** `pmset -g batt` names an InternalBattery: the core runs and reads it (`keepAwake.macBattery`). */
async function macHasBattery(): Promise<boolean> {
	return (await core().call<boolean>("keepAwake.macBattery", {}, { timeoutMs: 15_000 })).result;
}

function backendFor(userData: string, log: LidAwakeLog): LidBackend | null {
	if (process.platform === "darwin") {
		return new MacLidBackend({
			caffeinate: onExit => {
				const child = spawn("/usr/bin/caffeinate", ["-s", "-w", String(process.pid)], { stdio: "ignore" });
				let ended = false;
				const end = () => {
					if (!ended) onExit();
					ended = true;
				};
				child.once("error", end);
				child.once("exit", end);
				child.unref();
				return { stop: () => child.kill() };
			},
			hasBattery: macHasBattery,
			log,
		});
	}
	if (process.platform === "win32") {
		const system32 = join(process.env.SystemRoot ?? "C:\\Windows", "System32");
		const powercfg = join(system32, "powercfg.exe");
		return new WindowsLidBackend({
			powercfg: {
				run: async args => (await run(powercfg, [...args], { encoding: "utf8", windowsHide: true })).stdout,
				runSync: args => execFileSync(powercfg, [...args], { encoding: "utf8", windowsHide: true, timeout: 5000 }),
			},
			hasBattery: () => windowsHasBattery(join(system32, "WindowsPowerShell", "v1.0", "powershell.exe")),
			markerFile: join(userData, "lid-awake.json"),
			now: Date.now,
		});
	}
	return null;
}

export function createLidAwake(options: { userData: string; onAc: boolean; log: LidAwakeLog }): LidAwake | null {
	const backend = backendFor(options.userData, options.log);
	return backend ? new LidAwake({ backend, onAc: options.onAc, log: options.log }) : null;
}
