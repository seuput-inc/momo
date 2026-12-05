import { CONTROL_DIR_ENV, CONTROL_SOCKET_ENV } from "../../shared/control-protocol";
import { nativeBinPath } from "../native-bin";

const CONTROL_ENV = [
	CONTROL_SOCKET_ENV,
	CONTROL_DIR_ENV,
	// The marker Momo 0.7.8 and older set for a paired device's or the phone page's session (item 216 removed it):
	// one inherited from such a terminal is dropped, so an older `momo` binary on PATH never reads it as "refuse".
	"MOMO_CONTROL_OFF",
	"MOMO_CLI_COMMAND",
	"MOMO_SESSION_TOKEN",
	"MOMO_HUB_TOKEN",
	"MOMO_CLIENTS_TOKEN",
	"MOMO_SHELL_TOKEN",
] as const;

/** Where this app's control socket listens while it runs (`startControlSocket`); null before and after. */
let endpoint: { socket: string; dir: string } | null = null;

export function setControlEndpoint(next: { socket: string; dir: string } | null): void {
	endpoint = next;
}

/**
 * What a process Momo spawns is told about the control socket. Never `process.env`: a dev run or a child that
 * outlives this launch would hand on a stale address, so each spawn reads it here. Every session gets the same: this
 * computer's own, and the ones it runs for a paired computer or the phone page and their terminals (item 216, the
 * owner's rule of 5 Dec 2026: an authenticated device of the owner's drives Momo with the `momo` CLI like a local one).
 */
export function controlEnv(): Record<string, string> {
	const cli = { MOMO_CLI_COMMAND: nativeBinPath("momo") };
	return endpoint ? { ...cli, [CONTROL_SOCKET_ENV]: endpoint.socket, [CONTROL_DIR_ENV]: endpoint.dir } : cli;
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
