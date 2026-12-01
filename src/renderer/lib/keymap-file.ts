/**
 * The keymap as a file (unit 12, Orca's N02: `src/main/keybindings/keybinding-file-parser.ts` and
 * `KeybindingFileDiagnostics.tsx`, MIT, adapted): Settings › Keyboard saves a person's own shortcuts to a JSON file and
 * reads one back on another computer, after showing what would change and what in the file is wrong.
 *
 *     { "version": 1, "keybindings": { "<action id>": ["⌘K", "ctrl+shift+p"] } }
 *
 * A file holds the overrides only (an action it leaves out keeps its default), in the chord spellings `parseChord`
 * reads. Reading it never applies anything: an entry with an error is left out of the table it returns, so a table
 * read from a file never holds a chord two actions claim or one the native menu owns (`detectConflicts`).
 */
import {
	detectConflicts,
	KEYMAP_ACTIONS,
	type KeymapOverrides,
	type KeymapPlatform,
	PLATFORM,
	parseChord,
	serializeChord,
} from "./keymap";

export const KEYMAP_FILE_VERSION = 1;
export const KEYMAP_FILE_NAME = "momo-keybindings.json";
/** A keymap file is a few kilobytes; anything past this is not one. */
export const KEYMAP_FILE_MAX_BYTES = 256 * 1024;

export type KeymapFileDiagnostic =
	| { severity: "warning"; code: "unknownKey"; key: string }
	| { severity: "warning"; code: "unknownAction"; actionId: string }
	| { severity: "error"; code: "notList"; actionId: string }
	| { severity: "error"; code: "invalidChord"; actionId: string; chord: string }
	/** Two actions in the file claim the chord, or the native menu owns it: none of them gets it. */
	| { severity: "error"; code: "conflict"; chord: string; actionIds: string[] }
	/** The chord takes over another action's default or a key a focused control uses; it is still applied. */
	| { severity: "warning"; code: "shadow"; chord: string; actionIds: string[] };

export interface KeymapChange {
	actionId: string;
	/** Null is the action's default. */
	from: string[] | null;
	to: string[] | null;
}

export type KeymapFileRead =
	| { ok: true; table: KeymapOverrides; changes: KeymapChange[]; diagnostics: KeymapFileDiagnostic[] }
	| { ok: false; reason: "invalidJson" | "notKeymap" | "newerVersion" };

export function keymapFileText(overrides: KeymapOverrides): string {
	const keybindings: KeymapOverrides = {};
	// Actions in table order, so two exports of one keymap are the same bytes.
	for (const action of KEYMAP_ACTIONS) {
		const chords = overrides[action.id];
		if (chords?.length) keybindings[action.id] = chords;
	}
	return `${JSON.stringify({ version: KEYMAP_FILE_VERSION, keybindings }, null, "\t")}\n`;
}

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

function sameChords(a: readonly string[] | undefined, b: readonly string[] | undefined): boolean {
	return (a ?? []).length === (b ?? []).length && (a ?? []).every((chord, index) => chord === b?.[index]);
}

/** `text` as the table it would make, what changes from `current`, and what is wrong in it. */
export function readKeymapFile(
	text: string,
	current: KeymapOverrides,
	platform: KeymapPlatform = PLATFORM,
): KeymapFileRead {
	let value: unknown;
	try {
		value = JSON.parse(text);
	} catch {
		return { ok: false, reason: "invalidJson" };
	}
	if (!isRecord(value) || !isRecord(value.keybindings)) return { ok: false, reason: "notKeymap" };
	if (value.version !== undefined && value.version !== KEYMAP_FILE_VERSION) {
		return typeof value.version === "number" && value.version > KEYMAP_FILE_VERSION
			? { ok: false, reason: "newerVersion" }
			: { ok: false, reason: "notKeymap" };
	}
	const diagnostics: KeymapFileDiagnostic[] = [];
	for (const key of Object.keys(value)) {
		if (key !== "version" && key !== "keybindings" && key !== "$schema")
			diagnostics.push({ severity: "warning", code: "unknownKey", key });
	}
	const known = new Set<string>(KEYMAP_ACTIONS.map(action => action.id));
	const table: KeymapOverrides = {};
	for (const [actionId, list] of Object.entries(value.keybindings)) {
		if (!known.has(actionId)) {
			diagnostics.push({ severity: "warning", code: "unknownAction", actionId });
			continue;
		}
		if (!Array.isArray(list) || list.some(item => typeof item !== "string")) {
			diagnostics.push({ severity: "error", code: "notList", actionId });
			continue;
		}
		const chords: string[] = [];
		for (const raw of list as string[]) {
			const parsed = parseChord(raw);
			if (!parsed) {
				diagnostics.push({ severity: "error", code: "invalidChord", actionId, chord: raw });
				continue;
			}
			const chord = serializeChord(parsed);
			if (!chords.includes(chord)) chords.push(chord);
		}
		if (chords.length > 0) table[actionId] = chords;
	}
	for (const conflict of detectConflicts(KEYMAP_ACTIONS, table, platform)) {
		if (conflict.kind === "warning") {
			diagnostics.push({
				severity: "warning",
				code: "shadow",
				chord: conflict.chord,
				actionIds: conflict.actionIds,
			});
			continue;
		}
		diagnostics.push({ severity: "error", code: "conflict", chord: conflict.chord, actionIds: conflict.actionIds });
		for (const actionId of conflict.actionIds) {
			const left = table[actionId]?.filter(chord => chord !== conflict.chord);
			if (!left) continue;
			if (left.length > 0) table[actionId] = left;
			else delete table[actionId];
		}
	}
	const changes: KeymapChange[] = [];
	for (const action of KEYMAP_ACTIONS) {
		const from = current[action.id];
		const to = table[action.id];
		if (!sameChords(from, to)) changes.push({ actionId: action.id, from: from ?? null, to: to ?? null });
	}
	return { ok: true, table, changes, diagnostics };
}
