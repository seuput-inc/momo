// A non-omp tab holds its folder until its spawn ends. The core chooses the current stock host on each tick.
import { core } from "../core/process";

export function keepMcpSignInsFresh(cwd: string, everyMs?: number): () => void {
	const lifetime = new AbortController();
	void core()
		.call("stock.mcpHold", { cwd, client: process.pid, everyMs }, { signal: lifetime.signal, timeoutMs: Infinity })
		.catch(() => {});
	return () => lifetime.abort();
}
