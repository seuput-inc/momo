import {
	dropPaste,
	expandPasteMarkers,
	isMarkerSized,
	pasteMarkerSpans,
	pasteMarkerText,
	referencedPasteIds,
	releasePaste,
	shouldOfferPasteMenu,
	storePaste,
	widenToPasteMarkers,
} from "../../src/renderer/lib/paste-blobs";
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
	const blobs = ["🍑\n한글", "one\n".repeat(11), "", "$& $$ $1"].map(storePaste);
	try {
		const known = blobs.map(b => b.id);
		releasePaste(known[1]);
		const markers = blobs.map(({ id, content }) => pasteMarkerText(id, content));
		const tokens = [
			...markers,
			"",
			"🍑한",
			"[Paste #0]",
			"[Paste #99999999999999999999999999]",
			"[Paste #１]",
			...known.flatMap(id =>
				[
					"]",
					", 0 chars]",
					", +01 lines]",
					", 1 lines]",
					", +1 chars]",
					", 1 char]",
					", 1 chars",
					"x]",
					",\n2 chars]",
				].map(tail => `[Paste #00${id}${tail}`),
			),
		];
		const drafts = tokens.flatMap(token =>
			["", "🍑\n", markers[0], "[Paste #"].flatMap(prefix =>
				["", markers[1], token].map(suffix => prefix + token + suffix),
			),
		);
		compare(
			"paste_spans",
			drafts.map(draft => ({ draft, known })),
			({ draft }) => pasteMarkerSpans(draft),
		);
		const short = `[Paste #${known[0]}]`;
		const edits = [
			"",
			"🍑" + short + "한",
			short + short,
			markers[0] + markers[1],
			short + "\n[Paste #0] " + markers[2],
			"a" + markers[3] + "b🍑" + short + "c",
		];
		const ranges = edits.flatMap(draft => {
			const points = Array.from({ length: draft.length + 1 }, (_, i) => i);
			return points.flatMap(from => points.slice(from).map(to => ({ input: { draft, known }, from, to })));
		});
		compare("paste_widen", ranges, ({ input, from, to }) => widenToPasteMarkers(input.draft, from, to));
		const nested = storePaste("literal " + short);
		blobs.push(nested);
		const contents = blobs.map(({ id, content }) => ({ id, content }));
		const nestedMarker = pasteMarkerText(nested.id, nested.content);
		const submissions = [...drafts, ...edits, ...tokens.map(token => nestedMarker + token + markers[3])];
		compare(
			"paste_expand",
			submissions.map(draft => ({ draft, contents })),
			({ draft }) => ({ text: expandPasteMarkers(draft), ids: referencedPasteIds(draft) }),
		);
	} finally {
		for (const blob of blobs) dropPaste(blob.id);
	}
}
