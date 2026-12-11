import { core } from "../core/process";
import type { ControlBackend } from "./backend";
import { reserveControlEndpoint } from "./env";
import { ControlServer, type ControlTuning } from "./server";

export interface ControlSocketOptions {
	userData: string;
	backend: ControlBackend;
	platform?: NodeJS.Platform;
	log?: (line: string) => void;
	/** Shorter beats and limits for parity tests against the real core. */
	tuning?: ControlTuning;
}

export interface ControlSocketHandle {
	socket: string;
	dir: string;
	close(): Promise<void>;
}

// A start that failed (even before the core was available) stays visible in Settings for this app launch.
let latestStart = 0;
let forgetFailure: (() => void) | undefined;

export async function startControlSocket({
	userData,
	backend,
	platform = process.platform,
	log = () => undefined,
	tuning,
}: ControlSocketOptions): Promise<ControlSocketHandle | null> {
	forgetFailure?.();
	forgetFailure = undefined;
	const server = new ControlServer({ backend, tuning, log });
	latestStart = server.number;
	try {
		const endpoint = reserveControlEndpoint(userData, platform, server.number);
		await server.listen(endpoint);
		return { dir: endpoint.dir, socket: endpoint.socket, close: () => server.close() };
	} catch (error) {
		await server.close();
		const failure = error instanceof Error ? error.message : String(error);
		const restore = (generation: number) => {
			void core()
				.call("control.setFailure", { failure }, { generation })
				.catch(() => {});
		};
		if (latestStart === server.number) {
			forgetFailure = core().on("ready", (_data, _bin, generation) => restore(generation));
			if (core().generation) restore(core().generation);
		}
		log(`Control socket not started: ${failure}`);
		return null;
	}
}
