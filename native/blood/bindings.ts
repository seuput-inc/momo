import {
	actionKbd,
	KEYMAP_ACTIONS,
	type KeymapAction,
	platformDefaults,
	RESERVED_CHORDS,
	reservedChords,
	reservedChordsForGroup,
} from "../../src/renderer/lib/keymap";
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
	const replacements = [[], [""], ["⌘X", "⌃K"], ["Ctrl++"], ["⇧A"]];
	compare(
		"binding_primary",
		KEYMAP_ACTIONS.flatMap(action =>
			platforms.flatMap(platform => replacements.map(keys => ({ action, platform, keys }))),
		),
		({ action, platform, keys }) => actionKbd(action.id, { [action.id]: keys }, platform),
	);
	const groups = ["input", "native", null] as const;
	compare(
		"binding_reserved",
		platforms.flatMap(platform => groups.map(group => ({ platform, group, entries: RESERVED_CHORDS }))),
		({ platform, group }) => (group ? reservedChordsForGroup(group, platform) : reservedChords(platform)),
	);
}
