/**
 * Main's own door into the bridge's desktop slot module (`desktop_slot_bridge`, like `autopilot_bridge`): the slot
 * (src/main/desktop-slot.ts) answers a tab's acting run with `desktop_slot.grant` and takes the screen back with
 * `desktop_slot.revoke`. `get_desktop_slot` and `desktop_slot_stop` are answered in `ipc.ts`, where the slot is. The
 * core admits the method (`tabCommands.desktopSlotBridge`, crates/agentctl/src/sidecar/tab_commands.rs) before the
 * bridge is contacted.
 */
import { CoreError, core } from "../core/process";
import { LocalCommandError, type LocalHandler } from "./types";

/** The bridge methods main calls (resources/gui-bridge/desktop-slot.ts registers them). */
export const DESKTOP_SLOT_BRIDGE_METHODS = {
	grant: "desktop_slot.grant",
	revoke: "desktop_slot.revoke",
} as const;

export const handlers: Record<string, LocalHandler> = {
	desktop_slot_bridge: async (command, ctx) => {
		const { result } = await core()
			.call<{ method: string }>("tabCommands.desktopSlotBridge", { method: command.method })
			.catch((error: unknown) => {
				if (error instanceof CoreError && error.code === "invalid_method")
					throw new LocalCommandError(error.message, error.code);
				throw error;
			});
		return ctx.bridge.request(result.method, command.params);
	},
};
