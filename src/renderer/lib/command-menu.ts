/**
 * The command registry (command-registry.ts), loaded after the first screen: the composer asks for it with the tab's
 * command list, or when a `/` message is sent before that (use-composer-submit.ts holds the message meanwhile).
 */
import type { AvailableCommand } from "../../shared/rpc-types";
import { loadChunk } from "./chunk-load";
import type * as CommandRegistry from "./command-registry";

let registry: typeof CommandRegistry | undefined;

export async function loadCommandMenu(): Promise<typeof CommandRegistry> {
	registry ??= await loadChunk(() => import("./command-registry"));
	return registry;
}

export const commandMenuLoaded = (): boolean => registry !== undefined;

/** The palette's commands for `commands`; a caller loads the registry first. */
export function currentCommandMenu(commands: AvailableCommand[]): CommandRegistry.CommandMenuItem[] {
	if (!registry) throw new Error("The command registry is read before it loaded");
	return registry.buildCurrentCommandMenu(commands);
}
