/**
 * Hands each tab's stock usage read to the core's usage book (`crates/agent/src/usage`, `usage.ingestStock`), the one
 * owner of what the status bar strip, the usage popover and Insights › Usage show. Only a tab running under a
 * registered account reaches it, and the core keeps only an enabled OMP account's (Account-First, #58). A read that
 * failed marks the account's last refresh as failed until the next one lands (`usage.recordFailure`).
 */
import { core } from "./core/process";

type CoreCall = (method: string, params: Record<string, unknown>) => Promise<unknown>;

// Async, so a core that is not up (`core()` throwing) rejects here and the tab's read still answers.
const coreCall: CoreCall = async (method, params) => core().call(method, params);

/** A tab's `get_usage` answer, ingested for its account; never fails the read itself. */
export async function feedUsageBook(accountId: string | undefined, answer: unknown, call: CoreCall = coreCall) {
	if (!accountId) return;
	const reports = (answer as { reports?: unknown } | null)?.reports;
	if (!Array.isArray(reports)) return;
	await call("usage.ingestStock", { accountId, reports }).catch(() => undefined);
}

/** A tab's `get_usage` that threw: the account's last refresh failed. */
export async function failUsageBook(accountId: string | undefined, error: unknown, call: CoreCall = coreCall) {
	if (!accountId) return;
	const message = error instanceof Error ? error.message : String(error);
	await call("usage.recordFailure", { accountId, message, auth: false }).catch(() => undefined);
}

/** `get_usage` through the tab's bridge, its answer fed to the book before it goes back to the page. */
export async function readUsageIntoBook<T>(accountId: string | undefined, read: () => Promise<T>): Promise<T> {
	let answer: T;
	try {
		answer = await read();
	} catch (error) {
		await failUsageBook(accountId, error);
		throw error;
	}
	await feedUsageBook(accountId, answer);
	return answer;
}
