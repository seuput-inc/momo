/**
 * Autopilot's GUI-side commands. The coordinator (src/main/autopilot.ts) answers `get_autopilot` and
 * `set_autopilot` for a tab in `ipc.ts`, where the window and the pool are; what stays here is what needs
 * neither: the read-only branch comparison, main's own door into the bridge (`autopilot_bridge`, the way
 * `agent_control_confirm` reaches it), and the refusal to control a run outside the local window.
 */
import { AUTOPILOT_BRIDGE_METHODS } from "../../../resources/gui-bridge/modes/autopilot-contracts";
import { CoreError } from "../core/process";
import { coreGit } from "./git/exec";
import { LocalCommandError, type LocalHandler } from "./types";

const BRIDGE_METHODS: readonly string[] = Object.values(AUTOPILOT_BRIDGE_METHODS);
const REF = /^[^\s-][^\s]*$/;

function ref(value: unknown, what: string): string {
	if (typeof value !== "string" || !REF.test(value) || value.includes("..")) {
		throw new LocalCommandError(`Invalid ${what}.`, "invalid_ref");
	}
	return value;
}

export async function autopilotBranchStatus(command: Parameters<LocalHandler>[0]) {
	const root = command.root;
	if (typeof root !== "string" || root.length === 0) throw new LocalCommandError("Invalid root.", "invalid_root");
	const base = ref(command.base, "base branch");
	const branch = ref(command.branch, "branch");
	return coreGit<{ ahead: number; behind: number }>(
		"git.autopilotBranchStatus",
		{ root, base, branch },
		0,
		30_000,
	).catch((error: unknown) => {
		throw new LocalCommandError(
			error instanceof CoreError && error.code === "git_failed"
				? error.message
				: `Could not compare ${branch} with ${base}: git failed`,
			"git_failed",
		);
	});
}

export const handlers: Record<string, LocalHandler> = {
	autopilot_branch_status: autopilotBranchStatus,
	autopilot_bridge: async (command, ctx) => {
		const method = command.method;
		if (typeof method !== "string" || !BRIDGE_METHODS.includes(method)) {
			throw new LocalCommandError(`${String(method)} is not an autopilot method.`, "invalid_method");
		}
		return ctx.bridge.request(method, command.params);
	},
	set_autopilot: async () => {
		throw new LocalCommandError(
			"Autopilot is controlled from the Momo window on this computer.",
			"autopilot_local_only",
		);
	},
};
