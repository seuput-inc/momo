// Each non-omp tab holds the folder until its spawn ends. The core shares its refresh clock.
// Resolve the stock host on every pass: setup can install or replace omp while the tab lives.
import { CorePort } from "../core/ports";
import { core } from "../core/process";
import { ompAvailability } from "../omp-availability";
import { stockHelperHost } from "../stock-helper";

export function keepMcpSignInsFresh(
	cwd: string,
	host = (): string | null => (ompAvailability() === "missing" ? null : stockHelperHost()),
	everyMs?: number,
): () => void {
	const port = new CorePort({ host });
	void core()
		.call("stock.mcpHold", { cwd, client: process.pid, port: port.id, everyMs }, { timeoutMs: Infinity })
		.catch(() => {});
	return () => port.close();
}
