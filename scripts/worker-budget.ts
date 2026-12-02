import { availableParallelism, freemem, totalmem } from "node:os";

// The repo tools also run on fresh checkouts before Momo is built. Split the CPU
// capacity backed by available memory between simultaneous runs and each run's workers.
export function workerBudget(cores = availableParallelism(), free = freemem(), total = totalmem()): number {
	return Math.max(1, Math.floor(Math.sqrt((cores * Math.min(free, total)) / Math.max(total, 1))));
}
