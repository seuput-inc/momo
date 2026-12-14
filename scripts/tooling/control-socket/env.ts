import { CONTROL_DIR_ENV, CONTROL_SOCKET_ENV } from "../../../src/shared/control-protocol";

const CONTROL_ENV = [
	CONTROL_SOCKET_ENV,
	CONTROL_DIR_ENV,
	// The marker Momo 0.7.8 and older set for a paired device's or the phone page's session (item 216 removed it):
	// one inherited from such a terminal is dropped, so an older `momo` binary on PATH never reads it as "refuse".
	"MOMO_CONTROL_OFF",
	"MOMO_CLI_COMMAND",
	"MOMO_SESSION_LEASE",
	"MOMO_BOT_RESTART",
	"MOMO_HUB_TOKEN",
	"MOMO_CLIENTS_TOKEN",
	"MOMO_SHELL_TOKEN",
] as const;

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
