/**
 * Main's part of the provider CLIs' install and update state (the core's `agent/cli_manager`): it subscribes
 * (`cliTools.subscribe`, which also starts the core's background checks in a launch that checks on its own) at
 * launch and again whenever the core is ready after a restart (a new core has no subscriber and no timer), and hands
 * every `cliTools.state` event to the windows as `cli-tools:state`. Pages call the core directly for the state and the
 * actions (`cli-tools:*`, `crates/core/src/ipc/channels.json`).
 */

import type { CliToolsState } from "../shared/cli-tools";

export interface CliToolsCoreClient {
	call<T = unknown>(method: string, params?: Record<string, unknown>): Promise<{ result: T }>;
	on(event: string, listener: (data: unknown) => void): () => void;
}

export function connectCliTools(
	client: CliToolsCoreClient,
	opts: { userData: string; scheduled: boolean; push: (state: CliToolsState) => void },
): () => void {
	let revision = 0;
	const off = client.on("cliTools.state", data => {
		revision++;
		opts.push(data as CliToolsState);
	});
	const subscribe = () => {
		const read = ++revision;
		client
			.call<CliToolsState>("cliTools.subscribe", { userData: opts.userData, scheduled: opts.scheduled })
			.then(({ result }) => {
				if (revision === read) opts.push(result);
			})
			.catch((error: unknown) => console.warn("[cli-tools] subscribe failed", error));
	};
	const offReady = client.on("ready", subscribe);
	subscribe();
	return () => {
		revision++;
		off();
		offReady();
	};
}
