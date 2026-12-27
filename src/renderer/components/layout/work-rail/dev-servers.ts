import type { RpcAsyncJobItem } from "../../../../shared/rpc-types";
import { devServerUrl } from "../../../lib/panel-auto-open";

/** A running background job that serves a loopback address. */
export interface DevServer {
	/** The background job serving it (its Stop cancels the job). */
	jobId: string;
	url: string;
	host: string;
	command: string;
}

export function devServers(jobs: readonly RpcAsyncJobItem[]): DevServer[] {
	const servers = new Map<string, DevServer>();
	for (const job of jobs) {
		const url = devServerUrl({ toolName: "bash", command: job.label, text: job.resultPreview ?? "" });
		if (url && !servers.has(url))
			servers.set(url, { jobId: job.id, url, host: new URL(url).host, command: job.label });
	}
	return [...servers.values()];
}
