import { clampPreviewZoom } from "../../src/shared/preview";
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
}
