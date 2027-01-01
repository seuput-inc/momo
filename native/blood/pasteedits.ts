import {
	danglingPasteFragment,
	dropPaste,
	dropReferencedPastes,
	editPaste,
	expandPasteMarkerAsText,
	expandPasteMarkers,
	getPaste,
	pasteMarkerText,
	referencedPasteIds,
	releasePaste,
	storePaste,
} from "../../src/renderer/lib/paste-blobs";
import type { Compare } from "./verify";

interface Target {
	id: number;
	known: boolean;
	draft: string;
	content: string;
}

function withTargets(initial: (content: string) => string, check: (targets: Target[]) => void) {
	const contents = ["", "🍑한글", "$& $1 $$", "[Paste #0]", "\n".repeat(9), "a\r\n".repeat(10)];
	const short = (id: number) => `[Paste #${id}]`;
	const forms = [
		short,
		(id: number) => pasteMarkerText(id, "old"),
		(id: number) => `[Paste #00${id}, +11 lines]`,
		(id: number) => short(id).slice(0, -1),
		() => "",
	];
	const contexts = ["", "🍑\n", "[Paste #0]"].flatMap(prefix => [false, true].map(repeat => ({ prefix, repeat })));
	const targets: Target[] = [];
	try {
		// Allocate a separate id per case because the TypeScript helpers mutate the store.
		for (const content of contents) {
			for (const form of forms) {
				for (const { prefix, repeat } of contexts) {
					for (const known of [false, true]) {
						const { id } = storePaste(initial(content));
						if (!known) dropPaste(id);
						const draft = prefix + form(id) + (repeat ? " · " + short(id) : "") + "!";
						targets.push({ id, known, draft, content });
					}
				}
			}
		}
		check(targets);
	} finally {
		for (const { id } of targets) dropPaste(id);
	}
}

export function verifyPasteEdits(compare: Compare) {
	withTargets(
		() => "old",
		targets =>
			compare("paste_edit", targets, ({ id, draft, content }) => ({
				draft: editPaste(draft, id, content),
				blob: getPaste(id) ?? null,
			})),
	);
	withTargets(
		content => content,
		targets =>
			compare("paste_inline", targets, ({ id, draft }) => ({
				result: expandPasteMarkerAsText(draft, id),
				retained: !!getPaste(id),
			})),
	);
	const release = (index: number) => ({ kind: "release", index });
	const sequences = [0, 1, 14, 15, 16, 17, 18].flatMap(count => {
		const first = Array.from({ length: count }, (_, index) => release(index));
		return [0, 1, 7, 15, 16, 17].flatMap(index =>
			["release", "get", "drop"].flatMap(kind =>
				[[], [release(18)], [release(index), release(18), release(19)]].map(tail => ({
					size: 20,
					actions: [...first, { kind, index }, ...tail],
				})),
			),
		);
	});
	compare("paste_release", sequences, ({ size, actions }) => {
		const ids = Array.from({ length: size }, (_, i) => storePaste(String(i)).id);
		try {
			const reads: boolean[] = [];
			for (const { kind, index } of actions) {
				if (kind === "release") releasePaste(ids[index]);
				else if (kind === "drop") dropPaste(ids[index]);
				else reads.push(!!getPaste(ids[index]));
			}
			return { reads, available: ids.map(id => !!getPaste(id)) };
		} finally {
			for (const id of ids) dropPaste(id);
		}
	});
	const drafts = [];
	try {
		for (let active = 0; active < 16; active++) {
			for (let other = 0; other < 16; other++) {
				const contents = ["🍑", "\n", "", "$1"].map(content => {
					const { id } = storePaste(content);
					return { id, content };
				});
				const text = (mask: number) =>
					contents
						.map(({ id, content }, i) => (mask & (1 << i) ? pasteMarkerText(id, content) : "[Paste #0]"))
						.join("/");
				const draft = text(active);
				drafts.push({ contents, draft: draft + " " + draft, background: text(other) });
			}
		}
		compare("paste_consume", drafts, ({ contents, draft, background }) => {
			releasePaste(contents[0].id);
			dropReferencedPastes(draft);
			return {
				remaining: contents.filter(({ id }) => getPaste(id)).map(({ id }) => id),
				background: { text: expandPasteMarkers(background), ids: referencedPasteIds(background) },
			};
		});
	} finally {
		for (const { contents } of drafts) for (const { id } of contents) dropPaste(id);
	}
	const known = ["abc", "🍑"].map(text => storePaste(text).id);
	try {
		releasePaste(known[1]);
		const [a, b] = known;
		const full = pasteMarkerText(a, "x");
		const closing = pasteMarkerText(b, "\n".repeat(10)).slice(1);
		const starts = ["", full, closing, "[Paste #0!", "[Paste #0\n", "🍑" + full];
		const tails = [
			"",
			"]",
			", +3 lines]",
			", 4 chars]",
			", 1 lines]",
			", 2 chars",
			"\n" + closing,
			"x".repeat(24) + "z",
			"가".repeat(23) + "🍑",
			"🍑".repeat(13),
			full + closing,
			"[Paste #0]",
			"[Paste #999999999999999999999999]",
		];
		const fragments = [
			...starts,
			...[String(a), "00" + b, "0", "９", ""].flatMap(id =>
				["[Paste #", "Paste #"].flatMap(prefix => tails.map(tail => prefix + id + tail)),
			),
		];
		compare(
			"paste_fragment",
			starts.flatMap(start => fragments.map(fragment => ({ draft: start + fragment, known }))),
			({ draft }) => {
				const text = danglingPasteFragment(draft);
				return text === null ? null : Array.from({ length: text.length }, (_, i) => text.charCodeAt(i));
			},
		);
	} finally {
		for (const id of known) dropPaste(id);
	}
}
