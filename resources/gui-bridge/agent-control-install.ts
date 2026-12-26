import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";
import { install as installControl } from "./agent-control";
import type { ContextHookHost } from "./context-hook";
import { lookup, type ScopeLike } from "./omp/pi-coding-agent/config/registry";

export { methods } from "./agent-control";

// Both worker instructions and room receipts depend on the current approval mode.
export function install(pi: ExtensionAPI): void {
	// Stock overloads on() for each event. The shared idle hook uses its
	// generic signature to re-arm a context listener on session changes.
	installControl(pi as ExtensionAPI & ContextHookHost, () => {
		try {
			const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session;
			if (!session || !("settings" in session)) return undefined;
			const mode = lookup("tools.approvalMode")?.get(session.settings as ScopeLike);
			return typeof mode === "string" ? mode : undefined;
		} catch {
			// Keep the folder restriction and send the whole roster.
			return undefined;
		}
	});
}
