import { app } from "electron";
import {
	appendRuntimeLogAtPath,
	type RuntimeLogContext,
	type RuntimeLogReport,
	runtimeLogFile,
} from "./runtime-log-core";

export function runtimeLogPath(): string {
	return runtimeLogFile(app.getPath("userData"));
}

/** The writer's facts main puts first on every line (the core's `logs.*` methods take them too). */
export function runtimeLogContext(context: { windowId?: number; cwd?: string } = {}): RuntimeLogContext {
	return { appVersion: app.getVersion(), platform: process.platform, pid: process.pid, ...context };
}

export function writeRuntimeLog(report: RuntimeLogReport, context: { windowId?: number; cwd?: string } = {}): void {
	appendRuntimeLogAtPath(runtimeLogPath(), report, runtimeLogContext(context));
}
