import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";
import { install as installControl } from "./agent-control";
import { lookup } from "./omp/pi-coding-agent/config/registry";

export { methods } from "./agent-control";

// Read the worker's current mode on each prompt, including after a downgrade or restore.
export function install(pi: ExtensionAPI): void {
	installControl(pi, () => {
		try {
			const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session;
			return !!session && lookup("tools.approvalMode")?.get(session.settings) === "yolo";
		} catch {
			// Keep the folder restriction if the live setting is unavailable.
			return false;
		}
	});
}
