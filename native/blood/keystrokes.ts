import {
	composerEnterNewline,
	hasHardwareKeyboard,
	isHardwareKey,
	noteHardwareKey,
	resetHardwareKeyboardForTests,
} from "../../src/renderer/lib/hardware-keyboard";
import type { Compare } from "./verify";

export function verifyKeystrokes(compare: Compare) {
	const names = [
		"",
		"Shift",
		"Control",
		"Alt",
		"Meta",
		"CapsLock",
		"AltGraph",
		"Fn",
		"Unidentified",
		"Process",
		"Dead",
		"NumLock",
		"ScrollLock",
		"Escape",
		"Tab",
		"ArrowUp",
		"ArrowDown",
		"ArrowLeft",
		"ArrowRight",
		"Home",
		"End",
		"PageUp",
		"PageDown",
		"Insert",
		"Delete",
		"Enter",
		"Backspace",
		" ",
		"a",
		"Z",
		"한",
		"®",
		"🎵",
		"F",
		"F001",
		"f1",
		...Array.from({ length: 101 }, (_, i) => "F" + i),
		"F01",
	];
	const flags = Array.from({ length: 16 }, (_, i) => ({
		shiftKey: !!(i & 1),
		ctrlKey: !!(i & 2),
		metaKey: !!(i & 4),
		altKey: !!(i & 8),
	}));
	const events = names.flatMap(key => flags.map(mods => ({ key, ...mods })));
	compare("key_hardware", events, isHardwareKey);
	const switches = [false, true];
	const probes = events.filter(e => ["a", "Enter", "Dead", "Tab", "Backspace", "Process"].includes(e.key));
	const plain = { key: "Enter", ...flags[0] };
	const sequences = [
		[],
		...probes.flatMap(event => [
			[event, plain],
			[plain, event, plain],
		]),
	];
	compare(
		"key_newline",
		sequences.flatMap(sequence =>
			switches.flatMap(touch => switches.map(enterSends => ({ sequence, touch, enterSends }))),
		),
		({ sequence, touch, enterSends }) => {
			resetHardwareKeyboardForTests();
			try {
				const state = () => ({ seen: hasHardwareKeyboard(), newline: composerEnterNewline(touch, enterSends) });
				return [
					state(),
					...sequence.map(event => {
						noteHardwareKey(event);
						return state();
					}),
				];
			} finally {
				resetHardwareKeyboardForTests();
			}
		},
	);
}
