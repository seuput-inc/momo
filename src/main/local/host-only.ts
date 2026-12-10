/**
 * Commands only main itself sends a tab: the core's Look around wake (`agent_turn_scope`, through main's agent-control
 * host) and the sidecar's push of the person's conversation language and profile to a tab on another backend
 * (`standing_sections_set`). A window, a phone page and a paired device are refused wherever their commands enter
 * (ipc.ts `dispatchRpcCommand`, web/ws-router.ts, remote/host-services.ts), so none of them can start or release a
 * chat's read-only scope or write its standing instructions.
 */

import { hub, sharedInstance } from "../core/hub";

const commands = sharedInstance("hostCommands");
let refusals: ReadonlyMap<string, string> | undefined;

/**
 * Marks a dispatch main's agent-control host makes (`AgentControlHostDeps.dispatch`). A symbol never crosses IPC, a
 * socket or a paired link, so no other caller's payload carries it.
 */
export const HOST_ISSUED: unique symbol = Symbol("momo.host-issued");

/** Why `command` is refused from a caller other than main's own host, or undefined when anyone may send it. */
export function hostOnlyCommandRefusal(command: { type: string }): string | undefined {
	refusals ??= new Map(hub().callOnce<[string, string][]>(commands, "refusals"));
	return refusals.get(command.type);
}

/** Whether `payload` is a dispatch main's own host made. */
export function hostIssued(payload: object): boolean {
	return (payload as { [HOST_ISSUED]?: unknown })[HOST_ISSUED] === true;
}
