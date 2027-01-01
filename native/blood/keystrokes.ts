import {
	composerEnterNewline,
	hasHardwareKeyboard,
	isHardwareKey,
	noteHardwareKey,
	resetHardwareKeyboardForTests,
} from "../../src/renderer/lib/hardware-keyboard";
import { isImeKeyEvent, noteCompositionEnd } from "../../src/renderer/lib/ime";
import { chordFromEvent, eventToChord, onEscape } from "../../src/renderer/lib/keymap";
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
	const ended = 1000;
	const composing = [undefined, ...switches];
	const nativeEvents = [
		undefined,
		...composing.flatMap(flag => [undefined, 999, 1039, 1040].map(at => ({ isComposing: flag, timeStamp: at }))),
	];
	const imeEvents = [];
	for (const key of ["Enter", "Escape", "Process", "a"])
		for (const keyCode of [undefined, 13, 229])
			for (const isComposing of composing)
				for (const timeStamp of [undefined, 999, 1000, 1039.99, 1040, 1041])
					for (const nativeEvent of nativeEvents)
						imeEvents.push({ key, keyCode, isComposing, timeStamp, nativeEvent });
	const inputs = imeEvents.map(event => ({ event, ended }));
	noteCompositionEnd({ timeStamp: ended });
	try {
		compare("key_ime", inputs, ({ event }) => isImeKeyEvent(event));
		compare("key_escape", inputs, ({ event }) => {
			const calls: string[] = [];
			const handled = onEscape({ ...event, preventDefault: () => calls.push("preventDefault") }, () =>
				calls.push("dismiss"),
			);
			return { handled, calls };
		});
	} finally {
		noteCompositionEnd({ timeStamp: Number.NEGATIVE_INFINITY });
	}
	const codes = [
		"Keya",
		"KeyAB",
		"Digit",
		"Digit10",
		"Minus",
		"Equal",
		"BracketLeft",
		"BracketRight",
		"Backslash",
		"Semicolon",
		"Quote",
		"Backquote",
		"Comma",
		"Period",
		"Slash",
		..."ABCDEFGHIJKLMNOPQRSTUVWXYZ".split("").map(c => "Key" + c),
		...Array.from({ length: 10 }, (_, i) => "Digit" + i),
	];
	const coded = events.flatMap(event => ["", "KeyR"].map(code => ({ ...event, code })));
	for (const code of codes)
		for (const key of ["®", "Dead", "Enter", "F12", "F13", "한", "🎵"])
			for (const mods of [flags[2], flags[9], flags[15]]) coded.push({ ...mods, key, code });
	compare("key_chord", coded, event => ({ chord: eventToChord(event), lookup: chordFromEvent(event) }));
}
