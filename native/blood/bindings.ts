import {
	actionKbd,
	compileKeymap,
	detectConflicts,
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
	const choices = [[], ["⌘K"], ["⌃K", "ctrl+k"], ["Ctrl+R"], ["⌘N", "⌃N"], ["⇧A", "??"], ["⌃P", "⌘K"], ["⌃G", "⌃U"]];
	const table = KEYMAP_ACTIONS.slice(0, 3).map((action, i) => ({
		...action,
		defaults: [["⌘K", "⌃P"], ["⌃K"], ["⌘N", "⌘K"]][i],
		windowsDefaults: i === 2 ? ["⌃N"] : undefined,
	}));
	const batches = platforms.flatMap(platform =>
		choices.flatMap(a =>
			choices.flatMap(b =>
				choices.map(c => ({
					platform,
					rows: table.map((action, i) => ({ action, keys: [a, b, c][i] })),
				})),
			),
		),
	);
	const overrides = (rows: (typeof batches)[number]["rows"]) =>
		Object.fromEntries(rows.map(({ action, keys }) => [action.id, keys]));
	compare("binding_compile", batches, ({ platform, rows }) =>
		[...compileKeymap(table, overrides(rows), platform)].map(([chord, id]) => ({ chord, id })),
	);
	// Limit the third row to four choices to fit the repeated reservation table in one batch.
	const checks = batches
		.filter(({ rows }) => choices.indexOf(rows[2].keys) < 4)
		.map(batch => ({ ...batch, entries: RESERVED_CHORDS }));
	compare("binding_conflicts", checks, ({ platform, rows }) => detectConflicts(table, overrides(rows), platform));
}
