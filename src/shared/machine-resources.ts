/**
 * One computer's resources at a glance (the Resources popover's row per computer): Momo's processor use, the
 * machine's memory in use of its total, and what Momo holds. Derived from that computer's own `ResourceUsage`, on
 * this computer for itself and on a paired host for its devices (`host.resources.get`).
 */
import type { MachineResources, ResourceUsage } from "./ipc-types";

/** Momo's processor use now, summed over the app, every workspace (its chats and terminals) and closed sessions. */
export function momoCpu(usage: Pick<ResourceUsage, "app" | "closed" | "workspaces">): number | null {
	const rates = [usage.app.cpuPercent, usage.closed.cpuPercent, ...usage.workspaces.map(w => w.cpuPercent)].filter(
		(rate): rate is number => typeof rate === "number",
	);
	return rates.length > 0 ? rates.reduce((sum, rate) => sum + rate, 0) : null;
}

/** The row's figures of `usage`; with `detail` the whole reading rides along (the selected computer's list). */
export function machineResources(usage: ResourceUsage, detail: boolean): MachineResources {
	return {
		sampledAtMs: usage.sampledAtMs,
		cpuPercent: momoCpu(usage),
		momoBytes: usage.totalBytes,
		systemBytes: usage.systemBytes ?? null,
		availableBytes: usage.availableBytes ?? null,
		sessions: usage.workspaces.reduce((count, workspace) => count + workspace.sessions.length, 0),
		...(detail ? { usage } : {}),
	};
}
