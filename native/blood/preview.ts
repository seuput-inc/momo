import { beforeInputInputs, compositionInputs, keyInputs } from "../../src/renderer/lib/preview-keyboard";
import { clampPreviewZoom, portAddress, worktreeLocalhost } from "../../src/shared/preview";
import { previewProfileName } from "../../src/shared/preview-profiles";
import type { Compare } from "./verify";

export function verifyPreview(compare: Compare) {
	const names = new Set(["", " ", "  팀 😀 ", "\ufeffprofile\u3000"]);
	for (let code = 0; code <= 160; code++) {
		const c = String.fromCharCode(code);
		for (const name of [c + "x", "x" + c + "y", "x" + c]) names.add(name);
	}
	for (const token of ["a", "팀", "😀", "e\u0301"]) {
		for (const n of [19, 20, 21, 39, 40, 41]) names.add(" " + token.repeat(n) + " ");
	}
	compare("profile_name", [...names], previewProfileName);

	const zooms = new Set<number | null>([null, -100, 100]);
	for (let i = 0; i <= 250; i++) {
		const value = i / 100;
		zooms.add(value);
		if (i % 10 === 5) {
			zooms.add(value - Number.EPSILON * value);
			zooms.add(value + Number.EPSILON * value);
		}
	}
	// JSON carries a non-finite reading as null.
	compare("preview_zoom", [...zooms], value => clampPreviewZoom(value ?? Number.NaN));

	const paths = new Set<string>();
	for (const parent of ["", "/repo/", "C:\\repo\\", "mixed/dir\\"]) {
		for (const leaf of [
			"",
			" ",
			"--",
			"Foo Bar",
			"a..b---c",
			"O'Nei\"l",
			"팀",
			"x😀y",
			"Kit",
			"İdea",
			"x".repeat(46) + " y",
			"x".repeat(47) + " y",
			"a".repeat(49),
		]) {
			for (const suffix of ["", "/", "\\ \t/", "\u3000"]) paths.add(parent + leaf + suffix);
		}
	}
	const addresses = [...paths].flatMap(folder => [1, 3000, 65535].map(port => ({ folder, port })));
	compare("preview_host", addresses, ({ folder, port }) => ({
		host: worktreeLocalhost(folder),
		address: portAddress(port, folder),
	}));

	const keys = [];
	for (const key of [
		"Shift",
		"Control",
		"Alt",
		"Meta",
		"CapsLock",
		"NumLock",
		"ScrollLock",
		"Fn",
		"Dead",
		"Unidentified",
		"Process",
		"Compose",
		"Tab",
		"Enter",
		"ArrowLeft",
		"Backspace",
		"F10",
		"a",
		"A",
		"v",
		"V",
		" ",
		"1",
		"한",
		"😀",
		"K",
	]) {
		for (let mask = 0; mask < 16; mask++) {
			for (const keyCode of [0, 229])
				for (const isComposing of [false, true]) {
					keys.push({
						key,
						keyCode,
						isComposing,
						shiftKey: Boolean(mask & 1),
						ctrlKey: Boolean(mask & 2),
						altKey: Boolean(mask & 4),
						metaKey: Boolean(mask & 8),
					});
				}
		}
	}
	compare(
		"preview_keys",
		keys,
		event =>
			keyInputs(event)?.map(input => {
				if (input.t !== "key") throw new Error("Expected only key events");
				return { key: input.key, mods: input.mods ?? [] };
			}) ?? null,
	);

	const edits = [];
	for (const inputType of [
		"insertText",
		"insertFromPaste",
		"insertFromYank",
		"insertReplacementText",
		"insertFromDrop",
		"insertLineBreak",
		"insertParagraph",
		"deleteContentBackward",
		"deleteWordBackward",
		"deleteSoftLineBackward",
		"deleteHardLineBackward",
		"deleteContentForward",
		"deleteWordForward",
		"insertCompositionText",
		"historyUndo",
		"",
	]) {
		for (const data of [null, "", " ", "한글", "😀\ntext"]) {
			for (const pasted of [null, "", "paste", "붙여넣기"]) {
				for (const isComposing of [false, true]) edits.push({ inputType, data, pasted, isComposing });
			}
		}
	}
	compare("preview_text", edits, event => {
		const { inputs, prevent } = beforeInputInputs(event);
		return {
			prevent,
			inputs: inputs.map(input => {
				if (input.t === "key") return { kind: "key", value: input.key };
				if (input.t === "text") return { kind: "text", value: input.text };
				throw new Error("Unexpected preview input");
			}),
			committed: compositionInputs(event.data ?? ""),
		};
	});
}
