import { execFileSync } from "node:child_process";
import { availableParallelism, freemem, totalmem } from "node:os";
import { setTimeout as sleep } from "node:timers/promises";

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

function availableBytes(total: number) {
	return (process.platform === "darwin" ? macAvailableBytes(total) : undefined) ?? freemem();
}

// Use reclaimable memory on macOS. Split available CPU capacity between simultaneous
// repo commands and their own workers, including on checkouts without a native binary.
export function workerBudget(cores = availableParallelism(), free?: number, total = totalmem()): number {
	const available = free ?? availableBytes(total);
	return Math.max(1, Math.floor(Math.sqrt((cores * Math.min(available, total)) / Math.max(total, 1))));
}

// The renderer exhausted 1 and 2 GiB heaps. With 3 GiB it reached 2.6 GiB of
// used heap and 4.3 GiB combined RSS, including Vite's children. Reserve another
// 2 GiB above the heap for native allocations, child processes and the host.
export async function rendererBuildEnv(
	env: NodeJS.ProcessEnv,
	availableMiB = () => Math.floor(availableBytes(totalmem()) / 1024 ** 2),
	pause = () => sleep(1000),
): Promise<NodeJS.ProcessEnv> {
	const options = env.NODE_OPTIONS ?? "";
	const auto = env.MOMO_NODE_HEAP_MB;
	if (env.GITHUB_ACTIONS || !auto || !/^\d+$/.test(auto)) return env;
	const flag = `--max-old-space-size=${auto}`;
	const rest = options.slice(0, -flag.length);
	if (
		!options.endsWith(flag) ||
		(rest && !/\s$/.test(rest)) ||
		rest.replaceAll("_", "-").includes("--max-old-space-size")
	)
		return env;

	const minimum = 3072;
	const reserve = 2048;
	const deadline = performance.now() + 120_000;
	let free = availableMiB();
	if (free < minimum + reserve) {
		console.warn(`[build] waiting for ${minimum + reserve} MiB available for renderer transform (${free} MiB now)`);
		while (free < minimum + reserve) {
			if (performance.now() >= deadline) throw new Error(`Renderer build still has only ${free} MiB available`);
			await pause();
			free = availableMiB();
		}
	}
	const heap = Math.min(4096, Math.max(minimum, Math.floor(free / 2)));
	return { ...env, NODE_OPTIONS: `${rest}--max-old-space-size=${heap}` };
}
