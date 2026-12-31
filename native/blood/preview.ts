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
}
