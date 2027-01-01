import { KEYMAP_ACTIONS, type KeymapAction, platformDefaults } from "../../src/renderer/lib/keymap";
import type { Compare } from "./verify";

export function verifyBindings(compare: Compare) {
	const platforms = ["mac", "windows"] as const;
	const actions: KeymapAction[] = [...KEYMAP_ACTIONS];
	for (const defaults of [[], ["⌘K", "⌃K", "⌘K"], ["⌘?", "⌘??", "ctrl++"], ["⌘A", "⌘B"]]) {
		for (const windowsDefaults of [undefined, [], ["⌘K", "⌘K"], ["Ctrl+A"]]) {
			actions.push({ ...KEYMAP_ACTIONS[0], defaults, windowsDefaults });
		}
	}
	compare(
		"binding_defaults",
		actions.flatMap(action => platforms.map(platform => ({ action, platform }))),
		({ action, platform }) => platformDefaults(action, platform),
	);
}
