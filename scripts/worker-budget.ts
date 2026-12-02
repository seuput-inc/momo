import { execFileSync } from "node:child_process";
import { availableParallelism, freemem, totalmem } from "node:os";

function read(command: string, args: string[]): string {
	try {
		return execFileSync(command, args, { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"], timeout: 1000 });
	} catch {
		return "";
	}
}

export function macAvailableBytes(total: number, query = read): number | undefined {
	const level = query("/usr/sbin/sysctl", ["-n", "kern.memorystatus_level"]).trim();
	if (/^-?\d+$/.test(level) && Number(level) <= 100) return (total * Math.max(0, Number(level))) / 100;

	const stats = query("/usr/bin/vm_stat", []);
	const pageSize = Number(/\bpage size of (\d+) bytes\b/.exec(stats)?.[1]);
	const pages = [...stats.matchAll(/^Pages (?:free|inactive|speculative|purgeable):\s*(\d+)\.?\s*$/gm)];
	if (!(pageSize > 0) || pages.length !== 4) return undefined;
	return Math.min(
		total,
		pages.reduce((sum, [, count]) => sum + Number(count) * pageSize, 0),
	);
}

// Use reclaimable memory on macOS. Split available CPU capacity between simultaneous
// repo commands and their own workers, including on checkouts without a native binary.
export function workerBudget(cores = availableParallelism(), free?: number, total = totalmem()): number {
	const available = free ?? (process.platform === "darwin" ? macAvailableBytes(total) : undefined) ?? freemem();
	return Math.max(1, Math.floor(Math.sqrt((cores * Math.min(available, total)) / Math.max(total, 1))));
}
