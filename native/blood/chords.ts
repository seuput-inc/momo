import { formatChord, formatShortcut, parseChord, platformChord, serializeChord } from "../../src/renderer/lib/keymap";
import type { Compare } from "./verify";
export function verifyChords(compare: Compare) {
	const keys = [
		..."abcdefghijklmnopqrstuvwxyz0123456789+-=/.,한ß↑↓←→↵⇥␣⎋⌫⌦⇞⇟",
		"up",
		"Down",
		"Left",
		"RIGHT",
		"ArrowUp",
		"ArrowDown",
		"ArrowLeft",
		"ArrowRight",
		"Enter",
		"Return",
		"Tab",
		"Space",
		"Spacebar",
		"Esc",
		"Escape",
		"Backspace",
		"Del",
		"Delete",
		"PageUp",
		"PageDown",
		"f01",
		...Array.from({ length: 12 }, (_, i) => "F" + (i + 1)),
	];
	const masks = Array.from({ length: 16 }, (_, i) => i);
	const labels = new Set([
		"⌘",
		"⌘a⌘",
		"x⌥",
		"ctrl + shift - +",
		"Super+Return",
		"command-Del",
		"Option+Esc",
		"Meta+f02",
		"⌘ctrl+a",
		"  ⌘　k ",
		"⌘backspacK",
		"ctrl+bacKspace",
		"cmd + ctrl + -",
		"",
	]);
	for (const mask of masks) {
		const prefix = (mods: string[]) => mods.filter((_, i) => mask & (1 << i)).join("");
		for (const key of [...keys, "F0", "f13", "F001", "??", "🎵", ""]) {
			labels.add(prefix(["⌘", "⇧", "⌥", "⌃"]) + key);
			labels.add(prefix(["Cmd+", "Shift-", "Alt + ", "Control -"]) + key);
		}
	}
	compare("chord_parse", [...labels], parseChord);
	const chords = masks.flatMap(mask =>
		keys.map(key => ({ meta: !!(mask & 1), shift: !!(mask & 2), alt: !!(mask & 4), ctrl: !!(mask & 8), key })),
	);
	compare("chord_serialize", chords, serializeChord);
	const platforms = ["mac", "windows"] as const;
	const samples = [...labels].flatMap(label => platforms.map(platform => ({ label, platform })));
	compare("chord_platform", samples, ({ label, platform }) => platformChord(label, platform));
	compare("chord_format", samples, ({ label, platform }) => formatChord(label, platform));
	const alternatives = new Set(["", " / ", " / ⌘A", "⌘A / ", "⌘⎋ / ⌃⎋ / ⎋", "⌘A/⌃A", "⌘A / ⌃B / ⌘A"]);
	for (const label of labels) {
		alternatives.add([label, label.replaceAll("⌘", "⌃"), "⌥T", label].join(" / "));
	}
	compare(
		"chord_shortcut",
		[...alternatives].flatMap(label => platforms.map(platform => ({ label, platform }))),
		({ label, platform }) => formatShortcut(label, platform),
	);
}
