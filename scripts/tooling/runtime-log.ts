import { scriptProfile } from "../script-profile";
import {
	appendRuntimeLogAtPath,
	type RuntimeLogContext,
	type RuntimeLogReport,
	runtimeLogFile,
} from "./runtime-log-core";

export function runtimeLogPath(): string {
	return runtimeLogFile(scriptProfile().userData);
}

/** The writer's facts main puts first on every line (the core's `logs.*` methods take them too). */
export function runtimeLogContext(context: { windowId?: number; cwd?: string } = {}): RuntimeLogContext {
	return { appVersion: scriptProfile().version, platform: process.platform, pid: process.pid, ...context };
}

export function writeRuntimeLog(report: RuntimeLogReport, context: { windowId?: number; cwd?: string } = {}): void {
	appendRuntimeLogAtPath(runtimeLogPath(), report, runtimeLogContext(context));
}
