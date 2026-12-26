import type { RpcResponse } from "../../shared/rpc-types";
import { buildCommandMenu, type CommandAffordance, type CommandRegistryContext } from "../lib/command-registry";
import { translate } from "../lib/i18n";

export const ok = (data?: unknown) => ({ type: "response" as const, command: "x", success: true as const, data });

export function commandContext(
	reply: (command: string) => RpcResponse = command => ({ type: "response", command, success: true }),
): CommandRegistryContext {
	return {
		t: translate,
		isStreaming: false,
		fastModeEnabled: false,
		autoCompaction: false,
		autoRetry: false,
		prewalkArmed: false,
		availableCommands: [],
		openModelPicker: () => {},
		openSettings: () => {},
		openProviders: () => {},
		openFeedback: () => {},
		openRenameDialog: () => {},
		openSessionPicker: () => {},
		openBranchPicker: () => {},
		openSessionTree: () => {},
		openBenchmark: () => {},
		openHandoffDialog: () => {},
		openThemePicker: () => {},
		openRunSettings: () => {},
		openModes: () => {},
		openAgents: () => {},
		openInsights: () => {},
		openSessionInfo: () => {},
		openImportDialog: () => {},
		openProviderConfig: () => {},
		focusDockCard: () => {},
		retryTurn: async () => {},
		retryLastTurn: async () => {},
		forkSession: async () => {},
		hydrateSession: async () => {},
		rpc: {
			setFastMode: async () => reply("set_fast_mode"),
			setAutoCompaction: async () => reply("set_auto_compaction"),
			setAutoRetry: async () => reply("set_auto_retry"),
			compact: async () => reply("compact"),
			newSession: async () => {},
			setPrewalk: async () => reply("set_prewalk"),
			cycleModel: async () => {},
			cycleThinkingLevel: async () => {},
		},
	};
}

export function commandAffordance(ctx: CommandRegistryContext, name: string): CommandAffordance {
	const items = buildCommandMenu(ctx);
	const [top, sub] = name.split(" ");
	const topItem = items.find(item => item.name === top);
	if (!topItem) throw new Error(`missing menu item: ${top}`);
	if (sub === undefined) return topItem.affordance;
	if (topItem.affordance.kind !== "submenu") throw new Error(`${top} is not a submenu`);
	const item = topItem.affordance.items.find(candidate => candidate.name === name);
	if (!item) throw new Error(`missing submenu item: ${name}`);
	return item.affordance;
}
