import { isMarkerSized, pasteMarkerText, shouldOfferPasteMenu } from "../../src/renderer/lib/paste-blobs";
import type { Compare } from "./verify";

export function verifyPastes(compare: Compare) {
	const texts = [
		"",
		"모모",
		"🍑",
		"a\rb",
		"\r\n",
		...[9, 10, 11, 99, 100, 101].flatMap(count =>
			["\n", "\r\n"].flatMap(eol => [eol.repeat(count - 1), Array(count).fill("붙여넣기").join(eol)]),
		),
		...[999, 1000, 1001].flatMap(size => [
			"x".repeat(size),
			"가".repeat(size),
			"🍑".repeat(499) + "x".repeat(size - 998),
		]),
	];
	compare(
		"paste_size",
		texts.flatMap(text => [-1, 0, 1, 10, 11, 100, 101].map(threshold => ({ text, threshold }))),
		({ text, threshold }) => ({
			collapse: isMarkerSized(text),
			menu: shouldOfferPasteMenu(text.split("\n").length, threshold),
		}),
	);
	compare(
		"paste_marker",
		texts.flatMap(text => [1, 9, 10, 100, 123456789].map(id => ({ text, id }))),
		({ text, id }) => pasteMarkerText(id, text),
	);
}
