import { CONTROL_DIR_ENV, CONTROL_SOCKET_ENV } from "../../shared/control-protocol";
import { nativeBinPath } from "../native-bin";

import { type ControlEndpoint, endpointCall, planControlEndpoint } from "./endpoint";

const CONTROL_ENV = [
	CONTROL_SOCKET_ENV,
	CONTROL_DIR_ENV,
	// The marker Momo 0.7.8 and older set for a paired device's or the phone page's session (item 216 removed it):
	// one inherited from such a terminal is dropped, so an older `momo` binary on PATH never reads it as "refuse".
	"MOMO_CONTROL_OFF",
	"MOMO_CLI_COMMAND",
	"MOMO_SESSION_LEASE",
	"MOMO_HUB_TOKEN",
	"MOMO_CLIENTS_TOKEN",
	"MOMO_SHELL_TOKEN",
] as const;

// Node spawns can run synchronously while the core is binding or restarting. Keep the native projection
// returned with the reservation; only the handle it belongs to can invalidate it.
let projection: { server: number; env: Record<string, string> } | undefined;

export function reserveControlEndpoint(userData: string, platform: NodeJS.Platform, server: number): ControlEndpoint {
	const { endpoint, env } = planControlEndpoint(userData, platform, server);
	projection = { server, env };
	return endpoint;
}

export function forgetControlEnv(server: number): void {
	if (projection?.server === server) projection = undefined;
}

export function setControlEndpoint(next: { socket: string; dir: string } | null): void {
	const env = endpointCall<Record<string, string>>("select", { endpoint: next, cli: nativeBinPath("momo") });
	projection = next ? { server: 0, env } : undefined;
}

export function controlEnv(): Record<string, string> {
	return projection ? { ...projection.env } : { MOMO_CLI_COMMAND: nativeBinPath("momo") };
}

/**
 * `env` without the control socket's variables a login shell or a parent Momo passed on: a dev run started from
 * an Momo terminal would otherwise hand its sessions the parent's socket.
 */
export function withoutControlEnv(env: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
	const own = { ...env };
	for (const key of Object.keys(own)) {
		if (CONTROL_ENV.some(name => name === key.toUpperCase())) delete own[key];
	}
	return own;
}
