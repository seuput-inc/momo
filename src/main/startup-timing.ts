import { app } from "electron";
import type { StartupMark } from "../shared/startup-timing";
import { core } from "./core/process";
import { markMainStep } from "./hang-watchdog";
import { runtimeLogPath } from "./runtime-log";

// Keep the core's opaque checkpoint of main's own marks for this launch, including across a core restart. A page's marks
// never reach main: the core and the shell write them (`crates/core/src/ipc/runtime.rs`).
let checkpoint = Promise.resolve<string[]>([]);

function record(mark: string, details?: Record<string, string | number | boolean>): void {
	const elapsed = performance.now();
	checkpoint = checkpoint.then(async written => {
		try {
			const { result } = await core().call<{
				written: string[];
				phase: "startup" | "running";
				report: object;
			} | null>("runtime.startupMark", { written, mark, details, elapsed });
			if (result) {
				written = result.written;
				markMainStep(result.phase, mark);
				await core().call("logs.runtime", {
					file: runtimeLogPath(),
					context: { appVersion: app.getVersion(), platform: process.platform, pid: process.pid },
					report: result.report,
				});
			}
		} catch {
			// Diagnostic writes are best effort.
		}
		return written;
	});
}

export function markStartup(mark: StartupMark, details?: Record<string, string | number | boolean>): void {
	record(mark, details);
}
